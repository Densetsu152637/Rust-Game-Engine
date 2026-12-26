use super::*;

/// A step of [`atomic_replace`] at which a failure can be injected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistenceStage {
    /// Writing the temporary file.
    Write,
    /// Flushing the temporary file to disk.
    Flush,
    /// Renaming the temporary file over the target.
    Replace,
}
/// A test hook that fails a write at the stages for which it returns `true`; `None` in normal use.
pub type FailureInjection = Option<fn(PersistenceStage) -> bool>;

/// Resolve only macOS's standard temporary-directory aliases. The caller still
/// checks every component of the resulting root before creating directories.
pub(super) fn resolve_root(root: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(root)?;
    #[cfg(target_os = "macos")]
    for (alias, destination) in [("/var", "/private/var"), ("/tmp", "/private/tmp")] {
        if let Ok(suffix) = absolute.strip_prefix(alias)
            && let Ok(target) = fs::read_link(alias)
            && Path::new("/").join(target) == Path::new(destination)
        {
            // Do not canonicalize the complete root: that would hide arbitrary
            // links in the supplied path, including a symlinked root itself.
            return Ok(Path::new(destination).join(suffix));
        }
    }
    Ok(absolute)
}

#[cfg(test)]
thread_local! {
    pub(super) static PATH_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn link_error(path: &Path) -> Error {
    Error::new(
        "persistence.path.link",
        "Persistence paths cannot be symbolic links or junctions",
    )
    .at(path, "")
}

// Use directory enumeration data without reopening each entry by name.
pub(super) fn regular_entry(entry: &fs::DirEntry) -> Result<bool> {
    let kind = entry.file_type()?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if entry.metadata()?.file_attributes() & 0x400 != 0 {
            return Err(link_error(&entry.path()));
        }
    }
    if kind.is_symlink() {
        return Err(link_error(&entry.path()));
    }
    Ok(kind.is_file())
}

pub(super) fn reject_link(path: &Path) -> Result<()> {
    #[cfg(test)]
    PATH_PROBES.set(PATH_PROBES.get() + 1);
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            let link = {
                use std::os::windows::fs::MetadataExt;
                meta.file_type().is_symlink() || meta.file_attributes() & 0x400 != 0
            };
            #[cfg(not(windows))]
            let link = meta.file_type().is_symlink();
            if link {
                return Err(link_error(path));
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}
/// Temporary file is created in the destination directory, then flushed and atomically replaced.
///
/// # Errors
/// Returns a `persistence.*` error when the path or parent is rejected or the replacement fails,
/// and the I/O errors.
#[doc(hidden)]
pub fn atomic_replace(path: &Path, bytes: &[u8], fail: FailureInjection) -> Result<()> {
    atomic_replace_if(path, bytes, fail, || Ok(()))
}
/// Like [`atomic_replace`], but asks `allowed` directly before each attempt to replace the target,
/// when the temporary file is already complete on disk. An error keeps the target as it is.
///
/// # Errors
/// The error of `allowed`, and those of [`atomic_replace`].
#[doc(hidden)]
pub fn atomic_replace_if(
    path: &Path,
    bytes: &[u8],
    fail: FailureInjection,
    allowed: impl Fn() -> Result<()>,
) -> Result<()> {
    reject_link(path)?;
    let parent = path
        .parent()
        .ok_or_else(|| Error::new("persistence.path.invalid", "No parent directory"))?;
    reject_link(parent)?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    if fail.is_some_and(|f| f(PersistenceStage::Write)) {
        return Err(Error::new(
            "persistence.write.failed",
            "Injected write failure",
        ));
    }
    temporary.write_all(bytes)?;
    if fail.is_some_and(|f| f(PersistenceStage::Flush)) {
        return Err(Error::new(
            "persistence.flush.failed",
            "Injected flush failure",
        ));
    }
    temporary.as_file().sync_all()?;
    if fail.is_some_and(|f| f(PersistenceStage::Replace)) {
        return Err(Error::new(
            "persistence.replace.failed",
            "Injected replacement failure",
        ));
    }
    // Windows refuses to rename over a file while another thread briefly holds a
    // handle (for example a concurrent link check); retry before reporting failure.
    let mut attempt = 0_u64;
    loop {
        allowed()?;
        match temporary.persist(path) {
            Ok(_) => break,
            Err(e) if attempt < 8 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(5 * attempt));
                temporary = e.file;
            }
            Err(e) => return Err(Error::new("persistence.replace.failed", e.to_string())),
        }
    }
    #[cfg(unix)]
    File::open(parent)?.sync_all()?;
    Ok(())
}
