//! Deterministic zip and tar.gz writers over a staged package directory.
//!
//! Entries are sorted by path, directories come before their contents, every
//! entry has a fixed modification time and no owner, directories and the files
//! named in `executables` (paths relative to the package root, `/` separated) are mode 0755 and every other file is
//! 0644. The modes are written explicitly, so an archive built on Windows keeps
//! the executable bit when extracted on Linux or macOS.

use super::PackageFormat;
use engine_project::{Error, Result};
use std::fs::{self, File};
use std::io::{BufWriter, Seek, Write};
use std::path::{Path, PathBuf};

/// 2020-01-01T00:00:00Z. Zip cannot store dates before 1980.
const FIXED_UNIX_TIME: u64 = 1_577_836_800;
const DIRECTORY_MODE: u32 = 0o755;
const EXECUTABLE_MODE: u32 = 0o755;
const FILE_MODE: u32 = 0o644;

struct Entry {
    /// Forward-slash path below the top-level folder; empty for the folder itself.
    relative: String,
    source: PathBuf,
    directory: bool,
    mode: u32,
}

/// Populate a staging directory with `populate`, archive it as `folder/...` and
/// publish the archive at `destination` only when complete. An existing
/// destination is refused before and again when publishing.
///
/// # Errors
///
/// Returns `tooling.destination.exists`, `package.format` for a format other than zip
/// or tar.gz, `tooling.path` for a staged file name that is not UTF-8, the failure of
/// `populate`, an invalid Linux DLSS-G package input, or a staging, archive or I/O failure.
pub fn export_new_archive(
    destination: &Path,
    folder: &str,
    format: PackageFormat,
    executables: &[&str],
    populate: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    let plugin = linux_fg_library();
    export_archive(destination, folder, format, executables, |root| {
        populate(root)?;
        stage_linux_fg(root, plugin.as_deref())
    })
}

fn export_archive(
    destination: &Path,
    folder: &str,
    format: PackageFormat,
    executables: &[&str],
    populate: impl FnOnce(&Path) -> Result<()>,
) -> Result<()> {
    if destination.exists() {
        return Err(exists());
    }
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?;
    let staging = tempfile::Builder::new()
        .prefix(".engine-export-")
        .tempdir_in(&parent)?;
    populate(staging.path())?;
    let entries = collect(staging.path(), executables)?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".engine-export-")
        .suffix(".partial")
        .tempfile_in(&parent)?;
    {
        let writer = BufWriter::new(temporary.as_file_mut());
        match format {
            PackageFormat::Zip => write_zip(writer, folder, &entries)?,
            PackageFormat::TarGz => write_tar_gz(writer, folder, &entries)?,
            PackageFormat::Dir
            | PackageFormat::AppImage
            | PackageFormat::App
            | PackageFormat::SteamDepot => {
                return Err(Error::new(
                    "package.format",
                    "Only zip and tar.gz are archive formats",
                ));
            }
        }
    }
    // A temporary file is created 0600; published archives are world-readable.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temporary
            .as_file()
            .set_permissions(fs::Permissions::from_mode(FILE_MODE))?;
    }
    temporary.as_file().sync_all()?;
    temporary.persist_noclobber(destination).map_err(|error| {
        if destination.exists() {
            exists()
        } else {
            Error::from(error.error)
        }
    })?;
    Ok(())
}

const FG_NAME: &str = "libnvidia-ngx-dlssg.so.310.9.16";

/// Archives target the current host. AppImage export already requires Linux.
pub(super) fn linux_fg_library() -> Option<PathBuf> {
    if cfg!(target_os = "linux") {
        std::env::var_os("ENGINE_PACKAGE_DLSSG").map(PathBuf::from)
    } else {
        None
    }
}

/// NGX defaults to the executable directory. Only copy a specifically selected
/// file, never scan a runtime or SDK directory for redistributables.
pub(super) fn stage_linux_fg(root: &Path, plugin: Option<&Path>) -> Result<()> {
    use std::io::Read;
    let Some(path) = plugin else {
        return Ok(());
    };
    if !path.is_absolute() || path.file_name() != Some(FG_NAME.as_ref()) {
        return Err(Error::new(
            "package.dlssg",
            format!("ENGINE_PACKAGE_DLSSG must be an absolute path to {FG_NAME}"),
        ));
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        // Linux x86_64 and aarch64 O_NONBLOCK. Opening a FIFO without a
        // writer must not block before the regular-file check.
        const O_NONBLOCK: i32 = 0o4000;
        options.custom_flags(O_NONBLOCK);
    }
    let mut file = options
        .open(path)
        .map_err(|error| Error::new("package.dlssg", format!("Cannot open {FG_NAME}: {error}")))?;
    if !file.metadata()?.is_file() {
        return Err(Error::new("package.dlssg", "Expected a regular file"));
    }
    // ELF64, little-endian, ET_DYN and a matching e_machine. This is a
    // packaging sanity check. The publisher still verifies the SDK source.
    let mut header = [0; 20];
    file.read_exact(&mut header)
        .map_err(|error| Error::new("package.dlssg", format!("Cannot read {FG_NAME}: {error}")))?;
    let machine = match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => return Err(Error::new("package.dlssg", "Unsupported DLSS-G target")),
    };
    if &header[..6] != b"\x7fELF\x02\x01" || header[16..] != [3, 0, machine, 0] {
        return Err(Error::new(
            "package.dlssg",
            format!("Expected a matching Linux shared library for {FG_NAME}"),
        ));
    }
    let mut output = File::create_new(root.join(FG_NAME))?;
    output.write_all(&header)?;
    std::io::copy(&mut file, &mut output)?;
    output.flush()?;
    Ok(())
}

fn exists() -> Error {
    Error::new("tooling.destination.exists", "Destination must be new")
}

fn collect(root: &Path, executables: &[&str]) -> Result<Vec<Entry>> {
    let mut entries = vec![Entry {
        relative: String::new(),
        source: root.to_path_buf(),
        directory: true,
        mode: DIRECTORY_MODE,
    }];
    walk(root, "", executables, &mut entries)?;
    Ok(entries)
}

fn walk(directory: &Path, prefix: &str, executables: &[&str], out: &mut Vec<Entry>) -> Result<()> {
    let mut children = fs::read_dir(directory)?
        .map(|entry| entry.map_err(Error::from))
        .collect::<Result<Vec<_>>>()?;
    let mut named = Vec::with_capacity(children.len());
    for child in children.drain(..) {
        let name = child
            .file_name()
            .into_string()
            .map_err(|_| Error::new("tooling.path", "Package file names must be valid UTF-8"))?;
        named.push((name, child));
    }
    named.sort_by(|a, b| a.0.cmp(&b.0));
    for (file_name, child) in named {
        let relative = if prefix.is_empty() {
            file_name.clone()
        } else {
            format!("{prefix}/{file_name}")
        };
        let kind = child.file_type()?;
        if kind.is_dir() {
            out.push(Entry {
                relative: relative.clone(),
                source: child.path(),
                directory: true,
                mode: DIRECTORY_MODE,
            });
            walk(&child.path(), &relative, executables, out)?;
        } else if kind.is_file() {
            let executable = executables.contains(&relative.as_str());
            out.push(Entry {
                relative,
                source: child.path(),
                directory: false,
                mode: if executable {
                    EXECUTABLE_MODE
                } else {
                    FILE_MODE
                },
            });
        } else {
            return Err(Error::new(
                "tooling.path",
                "Packages hold only regular files and directories",
            ));
        }
    }
    Ok(())
}

fn entry_path(folder: &str, entry: &Entry) -> String {
    if entry.relative.is_empty() {
        folder.to_owned()
    } else {
        format!("{folder}/{}", entry.relative)
    }
}

fn write_tar_gz(sink: impl Write, folder: &str, entries: &[Entry]) -> Result<()> {
    let encoder = flate2::GzBuilder::new()
        .mtime(0)
        .write(sink, flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for entry in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mode(entry.mode);
        header.set_mtime(FIXED_UNIX_TIME);
        header.set_uid(0);
        header.set_gid(0);
        let path = entry_path(folder, entry);
        if entry.directory {
            header.set_entry_type(tar::EntryType::Directory);
            header.set_size(0);
            builder.append_data(&mut header, format!("{path}/"), std::io::empty())?;
        } else {
            let file = File::open(&entry.source)?;
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(file.metadata()?.len());
            builder.append_data(&mut header, path, file)?;
        }
    }
    builder.into_inner()?.finish()?.flush()?;
    Ok(())
}

fn write_zip(sink: impl Write + Seek, folder: &str, entries: &[Entry]) -> Result<()> {
    use zip::{CompressionMethod, DateTime, write::SimpleFileOptions};
    let archive = |error: zip::result::ZipError| Error::new("package.archive", error.to_string());
    let modified = DateTime::from_date_and_time(2020, 1, 1, 0, 0, 0)
        .map_err(|_| Error::new("package.archive", "Invalid fixed archive time"))?;
    let mut writer = zip::ZipWriter::new(sink);
    for entry in entries {
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Deflated)
            // Without this a Windows host writes DOS attributes and drops the modes.
            .system(zip::System::Unix)
            .last_modified_time(modified)
            .unix_permissions(entry.mode);
        let path = entry_path(folder, entry);
        if entry.directory {
            writer.add_directory(path, options).map_err(archive)?;
        } else {
            let mut file = File::open(&entry.source)?;
            // Entries of 4 GiB or more need zip64 headers.
            let options = options.large_file(file.metadata()?.len() >= u64::from(u32::MAX));
            writer.start_file(path, options).map_err(archive)?;
            std::io::copy(&mut file, &mut writer)?;
        }
    }
    writer.finish().map_err(archive)?.flush()?;
    Ok(())
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
pub(super) mod tests {
    use super::*;
    use std::io::Read;

    pub(crate) fn plugin_header() -> [u8; 21] {
        let mut bytes = *b"\x7fELF\x02\x01\x01\0\0\0\0\0\0\0\0\0\x03\0\x3e\0!";
        if cfg!(target_arch = "aarch64") {
            bytes[18] = 183;
        }
        bytes
    }

    #[test]
    fn linux_archives_preserve_plugin_name_and_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin = tmp.path().join("libnvidia-ngx-dlssg.so.310.9.16");
        fs::write(&plugin, plugin_header()).unwrap();
        let member = "game/libnvidia-ngx-dlssg.so.310.9.16";
        let build = |name: &str, format| {
            let dest = tmp.path().join(name);
            export_archive(&dest, "game", format, &["runtime"], |root| {
                fs::write(root.join("runtime"), b"host")?;
                stage_linux_fg(root, Some(&plugin))
            })
            .unwrap();
            File::open(dest).unwrap()
        };
        let mut zip = zip::ZipArchive::new(build("game.zip", PackageFormat::Zip)).unwrap();
        let mut bytes = Vec::new();
        zip.by_name(member)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        assert_eq!(bytes, plugin_header());

        let tar = build("game.tar.gz", PackageFormat::TarGz);
        let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tar));
        let mut entry = archive
            .entries()
            .unwrap()
            .map(|entry| entry.unwrap())
            .find(|entry| entry.path().unwrap().as_ref() == Path::new(member))
            .unwrap();
        assert_eq!(entry.header().mode().unwrap(), 0o644);
        bytes.clear();
        entry.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, plugin_header());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn plugin_selection_uses_only_explicit_linux_export_input() {
        use std::process::Command;
        const CHILD: &str = "ENGINE_TEST_FG_PACKAGE_CASE";
        if let Ok(case) = std::env::var(CHILD) {
            check_linux_exports(&case);
            return;
        }

        let tmp = tempfile::tempdir().unwrap();
        let plugin = tmp.path().join(FG_NAME);
        fs::write(&plugin, plugin_header()).unwrap();
        for case in ["unset", "valid", "invalid", "fifo"] {
            let mut command = Command::new(std::env::current_exe().unwrap());
            command
                .arg("plugin_selection_uses_only_explicit_linux_export_input")
                .env(CHILD, case)
                .env("NGX_RUNTIME_DIR", tmp.path())
                .env_remove("ENGINE_PACKAGE_DLSSG");
            if case == "valid" {
                command.env("ENGINE_PACKAGE_DLSSG", &plugin);
            } else if case == "invalid" {
                command.env("ENGINE_PACKAGE_DLSSG", tmp.path().join("wrong.so"));
            } else if case == "fifo" {
                fs::remove_file(&plugin).unwrap();
                run_bounded(Command::new("mkfifo").arg(&plugin), "mkfifo");
                command.env("ENGINE_PACKAGE_DLSSG", &plugin);
            }
            run_bounded(&mut command, case);
        }
    }

    #[cfg(target_os = "linux")]
    fn run_bounded(command: &mut std::process::Command, case: &str) {
        use std::time::{Duration, Instant};
        let mut child = command.spawn().unwrap();
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    assert!(status.success(), "{case}: {status}");
                    break;
                }
                Ok(None) if start.elapsed() < Duration::from_secs(15) => {
                    std::thread::sleep(Duration::from_millis(10));
                }
                result => {
                    let _ = child.kill();
                    child.wait().unwrap();
                    panic!("{case} failed or timed out: {result:?}");
                }
            }
        }
    }

    #[cfg(target_os = "linux")]
    fn check_linux_exports(case: &str) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dest = root.join("game.zip");
        let export = export_new_archive(&dest, "game", PackageFormat::Zip, &["runtime"], |stage| {
            fs::write(stage.join("runtime"), b"host")?;
            Ok(())
        });
        fs::write(root.join("runtime"), b"host").unwrap();
        let appdir = super::super::appimage::write_appdir_files(root, "Game");
        if matches!(case, "invalid" | "fifo") {
            assert!(export.is_err() && appdir.is_err());
            assert!(!dest.exists() && !root.join(FG_NAME).exists());
            return;
        }
        export.unwrap();
        appdir.unwrap();
        let mut zip = zip::ZipArchive::new(File::open(dest).unwrap()).unwrap();
        let plugin = zip.by_name(&format!("game/{FG_NAME}"));
        assert_eq!(plugin.is_ok(), case == "valid");
        assert_eq!(root.join(FG_NAME).exists(), case == "valid");
    }

    #[test]
    fn invalid_plugin_prevents_publication() {
        let tmp = tempfile::tempdir().unwrap();
        let plugin = tmp.path().join(FG_NAME);
        let dest = tmp.path().join("game.zip");
        let reject = |file: &Path| {
            let result = export_archive(&dest, "game", PackageFormat::Zip, &[], |root| {
                stage_linux_fg(root, Some(file))
            });
            assert!(result.is_err());
            assert!(!dest.exists());
        };
        reject(&plugin);
        reject(Path::new(FG_NAME));
        fs::write(&plugin, b"MZ").unwrap();
        reject(&plugin);
        let mut wrong_machine = plugin_header();
        wrong_machine[18] = 0;
        fs::write(&plugin, wrong_machine).unwrap();
        reject(&plugin);
        let other = tmp.path().join("libnvidia-ngx-dlssg.so.1");
        fs::write(&other, plugin_header()).unwrap();
        reject(&other);
    }
}
