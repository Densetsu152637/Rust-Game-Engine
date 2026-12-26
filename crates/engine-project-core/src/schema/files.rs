use super::*;

/// Canonicalize an existing file and reject traversal, absolute paths, and symlink escapes.
///
/// # Errors
///
/// `project.path.outside_root` when `relative` is empty, absolute or has a parent, root or
/// prefix component, or when the resolved path is not a file inside `root`;
/// `project.asset.missing` when it cannot be resolved; `project.file.io` when `root` cannot be.
pub fn confined_file(root: &Path, relative: &Path) -> Result<PathBuf> {
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative.components().any(|c| {
            matches!(
                c,
                PathComponent::ParentDir | PathComponent::RootDir | PathComponent::Prefix(_)
            )
        })
    {
        return Err(Error::new(
            "project.path.outside_root",
            "Expected a project-relative path without parent traversal",
        )
        .at(relative, ""));
    }
    let root = fs::canonicalize(root)?;
    let file = fs::canonicalize(root.join(relative))
        .map_err(|e| Error::new("project.asset.missing", e.to_string()).at(relative, ""))?;
    if !file.starts_with(&root) || !file.is_file() {
        return Err(Error::new(
            "project.path.outside_root",
            "Referenced file must exist inside project root",
        )
        .at(relative, ""));
    }
    Ok(file)
}
/// Reads a file of at most `limit` bytes.
///
/// # Errors
/// Returns `project.file.too_large` for a longer file, and the I/O error.
#[doc(hidden)]
pub fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::new(
            "project.file.too_large",
            format!("File exceeds {limit} bytes"),
        )
        .at(path, ""));
    }
    Ok(bytes)
}
/// Loads and validates the scene document at `relative` under `root`, at most 16 MiB.
///
/// # Errors
///
/// The errors of [`confined_file`]; `project.file.too_large`, `project.file.io` or
/// `project.document.malformed` when the file cannot be read or parsed; and the errors of
/// [`Scene::validate`].
pub fn load_scene(root: &Path, relative: &Path) -> Result<Scene> {
    let file = confined_file(root, relative)?;
    parse_scene(relative, &read_bounded(&file, 16 * 1024 * 1024)?)
}

/// Decode and validate a scene after a bounded read. The caller owns path confinement.
///
/// # Errors
/// Returns the document and validation errors of [`load_scene`].
#[doc(hidden)]
pub fn parse_scene(relative: &Path, bytes: &[u8]) -> Result<Scene> {
    if bytes.len() > 16 * 1024 * 1024 {
        return Err(Error::new("project.file.too_large", "Scene exceeds 16 MiB"));
    }
    let mut scene: Scene = serde_json::from_slice(bytes)?;
    scene.source = relative.to_owned();
    scene.validate()?;
    Ok(scene)
}
