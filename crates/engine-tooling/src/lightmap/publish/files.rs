//! Where the files of a bake are, and the only functions that read, write or delete them. The
//! directory of a scene and the names in it are fixed by the scene and by the content of the
//! maps, never by a record.
use crate::lightmap::error::LightmapToolError;
use crate::lightmap::types::{PayloadRecord, Result, ToolWarning};
use engine_project::indirect::LightmapFormat;
use engine_project::{Error, confined_file, persistence::atomic_replace, schema::read_bounded};
use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::Duration;

const MIB: u64 = 1024 * 1024;
/// Largest manifest and scene that the project loader reads.
pub(crate) const DOCUMENT_LIMIT: u64 = 16 * MIB;
/// Largest `indirect` descriptor that the project loader reads.
pub(crate) const DESCRIPTOR_LIMIT: u64 = MIB;
/// Largest mesh file that the project loader reads.
pub(crate) const MESH_LIMIT: u64 = 64 * MIB;
pub(crate) const RECORD_LIMIT: u64 = 4 * MIB;
pub(crate) const PENDING_LIMIT: u64 = 32 * MIB;
/// Largest edge of a map that the project loader reads.
pub(crate) const MAX_MAP_EDGE: u32 = 2048;
/// The format of the maps that a bake writes. Bakes before it have [`LightmapFormat::Rgb32f`].
pub(crate) const BAKED_FORMAT: LightmapFormat = LightmapFormat::Rgb9e5;

fn path_error(path: &Path, message: &str) -> LightmapToolError {
    Error::new("lightmap.path", message).at(path, "").into()
}

fn io_error(path: &Path, error: std::io::Error) -> LightmapToolError {
    Error::from(error).at(path, "").into()
}

/// BLAKE3 in hex.
pub(crate) fn hash(bytes: &[u8]) -> String {
    blake3::hash(bytes).to_hex().to_string()
}

/// The project-relative path of a scene, with `/`, and its file. `scene` is relative to the
/// project root, or an absolute path inside it. Every spelling of one file gives the same path.
pub(crate) fn locate_scene(root: &Path, scene: &Path) -> Result<(PathBuf, String)> {
    let outside = || path_error(scene, "The scene is outside the project");
    let canonical;
    let relative = if !scene.is_absolute() {
        scene
    } else if let Ok(relative) = scene.strip_prefix(root) {
        relative
    } else if is_remote(scene) {
        return Err(outside());
    } else {
        canonical = fs::canonicalize(scene).map_err(|error| io_error(scene, error))?;
        canonical.strip_prefix(root).map_err(|_| outside())?
    };
    let file = confined_file(root, relative)?;
    let name = file
        .strip_prefix(root)
        .ok()
        .and_then(slash_path)
        .ok_or_else(|| path_error(scene, "The scene path is not valid UTF-8"))?;
    Ok((file, name))
}

/// Whether opening the path would contact another computer or a device.
fn is_remote(path: &Path) -> bool {
    match path.components().next() {
        Some(Component::Prefix(prefix)) => {
            !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => false,
    }
}

fn slash_path(path: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = path
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    parts.map(|parts| parts.join("/"))
}

/// The name of a scene in asset IDs and directories: its ID with everything but ASCII letters,
/// digits, `-` and `_` replaced by `-`, in lower case and at most 48 characters, then `-` and the
/// first 8 hex digits of the BLAKE3 hash of its project-relative path with `/`. The hash keeps
/// scenes with similar IDs apart and the name off the reserved names of Windows.
pub(crate) fn scene_key(scene_id: &str, scene_path: &str) -> String {
    let name: String = scene_id
        .chars()
        .take(48)
        .map(|character| match character {
            'a'..='z' | '0'..='9' | '-' | '_' => character,
            'A'..='Z' => character.to_ascii_lowercase(),
            _ => '-',
        })
        .collect();
    format!("{name}-{:.8}", hash(scene_path.as_bytes()))
}

/// The files of one scene of a project.
#[derive(Clone, Debug)]
pub(crate) struct Site {
    /// Canonical project root.
    pub(crate) root: PathBuf,
    /// Project-relative scene path with `/`.
    pub(crate) scene: String,
    key: String,
}

impl Site {
    pub(crate) fn new(root: PathBuf, scene: String, scene_id: &str) -> Self {
        Self {
            root,
            key: scene_key(scene_id, &scene),
            scene,
        }
    }

    /// The ID of the asset that a bake creates when no camera names one.
    pub(crate) fn asset_id(&self) -> String {
        format!("lightmaps-{}", self.key)
    }

    /// Project-relative path of a file in the directory of the scene.
    pub(crate) fn relative(&self, file: &str) -> String {
        format!("assets/lightmaps/{}/{file}", self.key)
    }

    /// Project-relative path of the descriptor of [`Self::asset_id`].
    pub(crate) fn descriptor(&self) -> String {
        self.relative("indirect.json")
    }

    /// The path of a file in the directory of the scene, after checking that no part of the
    /// directory is a link. `None` when the directory does not exist.
    pub(crate) fn file(&self, name: &str) -> Result<Option<PathBuf>> {
        Ok(self.directory(None)?.map(|directory| directory.join(name)))
    }

    /// Creates the directory of the scene where it is missing and adds what it creates to
    /// `created`.
    pub(crate) fn create_directory(&self, created: &mut Vec<PathBuf>) -> Result<PathBuf> {
        self.directory(Some(created))?
            .ok_or_else(|| path_error(&self.root, "The output directory disappeared"))
    }

    fn directory(&self, mut created: Option<&mut Vec<PathBuf>>) -> Result<Option<PathBuf>> {
        let mut path = self.root.clone();
        for part in ["assets", "lightmaps", self.key.as_str()] {
            let parent = path.clone();
            path.push(part);
            if !is_directory(&path)? {
                let Some(created) = created.as_deref_mut() else {
                    return Ok(None);
                };
                fs::create_dir(&path).map_err(|error| io_error(&path, error))?;
                created.push(path.clone());
                sync_directory(&parent)?;
            }
        }
        let canonical = fs::canonicalize(&path).map_err(|error| io_error(&path, error))?;
        if !canonical.starts_with(&self.root) {
            return Err(path_error(
                &path,
                "The lightmap directory is outside the project",
            ));
        }
        Ok(Some(path))
    }

    /// Removes the directory of the scene when it is empty, and its parent when that is empty too.
    pub(crate) fn remove_empty_directories(&self) {
        if let Ok(Some(directory)) = self.directory(None) {
            // Best effort: `remove_dir` keeps a directory that has any file.
            let _ = fs::remove_dir(&directory)
                .and_then(|()| directory.parent().map_or(Ok(()), fs::remove_dir));
        }
    }
}

/// Makes a new directory survive a power loss; Windows has no such call.
fn sync_directory(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|error| io_error(path, error))?;
    let _ = path;
    Ok(())
}

/// Symbolic links, and on Windows every reparse point, such as a junction.
fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    let reparse = std::os::windows::fs::MetadataExt::file_attributes(metadata) & 0x400 != 0;
    #[cfg(not(windows))]
    let reparse = false;
    reparse || metadata.file_type().is_symlink()
}

/// Metadata of the path itself, never of the target of a link.
fn metadata(path: &Path) -> Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(Some(metadata)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(path, error)),
    }
}

fn is_directory(path: &Path) -> Result<bool> {
    match metadata(path)? {
        None => Ok(false),
        Some(found) if found.is_dir() && !is_link(&found) => Ok(true),
        Some(_) => Err(path_error(path, "Expected a directory that is not a link")),
    }
}

/// Whether the file exists. A link, a directory or a device is an error.
pub(crate) fn is_file(path: &Path) -> Result<bool> {
    match metadata(path)? {
        None => Ok(false),
        Some(found) if found.is_file() && !is_link(&found) => Ok(true),
        Some(_) => Err(path_error(
            path,
            "Expected a regular file that is not a link",
        )),
    }
}

/// The content of a regular file, or `None` when it does not exist.
pub(crate) fn read_file(path: &Path, limit: u64) -> Result<Option<Vec<u8>>> {
    if !is_file(path)? {
        return Ok(None);
    }
    Ok(Some(read_bounded(path, limit)?))
}

/// Whether the file holds exactly `expected`; `None` stands for no file.
pub(crate) fn holds(path: &Path, expected: Option<&[u8]>) -> Result<bool> {
    let (true, Some(expected)) = (is_file(path)?, expected) else {
        return Ok(!is_file(path)? && expected.is_none());
    };
    let length = expected.len() as u64;
    let mut found = Vec::new();
    fs::File::open(path)
        .and_then(|file| file.take(length + 1).read_to_end(&mut found))
        .map_err(|error| io_error(path, error))?;
    Ok(found == expected)
}

/// Writes a file through a temporary file and an atomic replace.
pub(crate) fn write_file(path: &Path, bytes: &[u8]) -> Result<()> {
    // Unix creates the temporary file with mode 0600; keep the mode of the replaced file.
    #[cfg(unix)]
    let permissions = fs::metadata(path).ok().map(|found| found.permissions());
    atomic_replace(path, bytes, None)?;
    #[cfg(unix)]
    if let Some(permissions) = permissions {
        // Best effort: the content is already in place.
        let _ = fs::set_permissions(path, permissions);
    }
    Ok(())
}

/// Deletes a regular file. Windows refuses while another program, such as a virus scanner, has
/// the file open, so a failure is tried again a few times.
pub(crate) fn remove_file(path: &Path) -> Result<()> {
    if !is_file(path)? {
        return Ok(());
    }
    let mut attempt = 0_u64;
    loop {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) if attempt < 8 => {
                attempt += 1;
                std::thread::sleep(Duration::from_millis(5 * attempt));
            }
            Err(error) => return Err(io_error(path, error)),
        }
    }
}

/// The file name of map `index` in `format` whose bytes have `hash`.
pub(crate) fn payload_name(hash: &str, index: usize, format: LightmapFormat) -> String {
    let extension = match format {
        LightmapFormat::Rgb32f => "rgb32f",
        LightmapFormat::Rgb9e5 => "rgb9e5",
    };
    format!("lm-{hash:.16}-{index}.{extension}")
}

/// The format of a recorded map, which only its name states. Whether the whole name is valid is
/// for [`payload_name`] to say.
pub(crate) fn payload_format(payload: &PayloadRecord) -> LightmapFormat {
    if payload.file.ends_with(".rgb9e5") {
        LightmapFormat::Rgb9e5
    } else {
        LightmapFormat::Rgb32f
    }
}

/// Bytes of a map with `size` texels in `format`.
pub(crate) fn payload_length(size: [u32; 2], format: LightmapFormat) -> u64 {
    u64::from(size[0]) * u64::from(size[1]) * format.texel_bytes()
}

/// What is on disk under the name of a map.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PayloadFile {
    Missing,
    Intact,
    /// Other content, or not a regular file.
    Damaged,
}

pub(crate) fn check_payload(path: &Path, payload: &PayloadRecord) -> Result<PayloadFile> {
    let Some(found) = metadata(path)? else {
        return Ok(PayloadFile::Missing);
    };
    if !found.is_file() || is_link(&found) {
        return Ok(PayloadFile::Damaged);
    }
    let length = payload_length(payload.size, payload_format(payload));
    let mut hasher = blake3::Hasher::new();
    // From here on everything is read from the one open handle.
    let intact = fs::File::open(path)
        .and_then(|file| {
            Ok(file.metadata()?.len() == length
                && std::io::copy(&mut file.take(length + 1), &mut hasher)? == length)
        })
        .map_err(|error| io_error(path, error))?;
    if intact && hasher.finalize().to_hex().as_str() == payload.hash {
        Ok(PayloadFile::Intact)
    } else {
        Ok(PayloadFile::Damaged)
    }
}

/// Deletes the maps of `listed` whose names are not in `keep`. A file whose content is not the
/// recorded one, or that cannot be deleted, stays and gives a warning. The names must have been
/// checked against [`payload_name`].
pub(crate) fn delete_payloads<'a>(
    site: &Site,
    listed: impl Iterator<Item = &'a PayloadRecord>,
    keep: &BTreeSet<String>,
) -> Result<Vec<ToolWarning>> {
    let mut seen = BTreeSet::new();
    let mut warnings = Vec::new();
    for payload in listed {
        if keep.contains(&payload.file) || !seen.insert(&payload.file) {
            continue;
        }
        let Some(path) = site.file(&payload.file)? else {
            break;
        };
        let deleted = match check_payload(&path, payload) {
            Ok(PayloadFile::Missing) => true,
            Ok(PayloadFile::Intact) => remove_file(&path).is_ok(),
            Ok(PayloadFile::Damaged) | Err(_) => false,
        };
        if !deleted {
            warnings.push(ToolWarning::FileNotDeleted { path });
        }
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_scene_key_is_a_safe_file_name() {
        for id in [
            "Main Level",
            "..\\..\\x",
            "/etc",
            "C:evil",
            "con",
            "\u{e9}t\u{e9}",
            "x".repeat(256).as_str(),
        ] {
            let key = scene_key(id, "scenes/main.json");
            assert!(key.len() <= 57, "{key}");
            assert!(
                key.bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_".contains(&byte)),
                "{key}"
            );
        }
        assert!(scene_key("Main Level", "a.json").starts_with("main-level-"));
        assert_ne!(scene_key("a", "a.json"), scene_key("a", "b.json"));
    }

    #[test]
    fn scenes_are_found_by_every_spelling_but_only_inside_the_project() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        fs::create_dir_all(root.join("scenes")).unwrap();
        fs::write(root.join("scenes/main.json"), "{}").unwrap();
        fs::write(directory.path().join("outside.json"), "{}").unwrap();
        let root = fs::canonicalize(root).unwrap();
        let absolute = root.join("scenes/main.json");
        for scene in [
            Path::new("scenes/main.json"),
            Path::new("./scenes/main.json"),
            absolute.as_path(),
        ] {
            assert_eq!(
                locate_scene(&root, scene).unwrap(),
                (absolute.clone(), "scenes/main.json".to_owned())
            );
        }
        let outside = directory.path().join("outside.json");
        for scene in [
            Path::new("../outside.json"),
            Path::new("scenes/../../outside.json"),
            Path::new("scenes"),
            Path::new("missing.json"),
            Path::new(""),
            Path::new("//server/share/scene.json"),
            outside.as_path(),
        ] {
            assert!(locate_scene(&root, scene).is_err(), "{scene:?}");
        }
    }

    #[test]
    fn content_is_compared_exactly() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("a");
        assert!(holds(&path, None).unwrap());
        assert!(!holds(&path, Some(b"")).unwrap());
        fs::write(&path, b"ab").unwrap();
        assert!(holds(&path, Some(b"ab")).unwrap());
        for other in [None, Some("a"), Some("abc"), Some("ax")] {
            assert!(!holds(&path, other.map(str::as_bytes)).unwrap());
        }
        assert!(holds(directory.path(), None).is_err());
    }
}
