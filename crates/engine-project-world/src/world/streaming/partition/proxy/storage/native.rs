//! Pin each Windows directory component without sharing delete access.
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub(super) struct Directory {
    root: PathBuf,
    _guards: Vec<File>,
}

#[cfg(windows)]
fn guarded(path: &Path, directory: bool, lock: bool) -> io::Result<File> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const REPARSE_POINT: u32 = 0x400;
    const SHARE_READ_WRITE: u32 = 3;
    let file = File::options()
        .read(true)
        .write(lock)
        .create(lock)
        .share_mode(SHARE_READ_WRITE)
        .custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS)
        .open(path)?;
    let metadata = file.metadata()?;
    if metadata.file_attributes() & REPARSE_POINT != 0
        || (directory && !metadata.is_dir())
        || (!directory && !metadata.is_file())
    {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

#[cfg(not(windows))]
fn guarded(_: &Path, _: bool, _: bool) -> io::Result<File> {
    Err(io::ErrorKind::Unsupported.into())
}

impl Directory {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let root = std::path::absolute(path)?;
        let mut guards = Vec::new();
        let ancestors: Vec<_> = root.ancestors().collect();
        for ancestor in ancestors.into_iter().rev() {
            if ancestor.file_name().is_some() {
                guards.push(guarded(ancestor, true, false)?);
            }
        }
        let last = guards.last().ok_or(io::ErrorKind::InvalidInput)?;
        if last.metadata()?.permissions().readonly() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self {
            root,
            _guards: guards,
        })
    }

    pub(super) fn regular(&self, name: &str, lock: bool) -> io::Result<File> {
        guarded(&self.root.join(name), false, lock)
    }

    pub(super) fn visit(&self, mut visit: impl FnMut(&str) -> io::Result<()>) -> io::Result<()> {
        for entry in fs::read_dir(&self.root)? {
            if let Some(name) = entry?.file_name().to_str() {
                visit(name)?;
            }
        }
        Ok(())
    }

    pub(super) fn remove(&self, name: &str) -> io::Result<()> {
        fs::remove_file(self.root.join(name))
    }

    pub(super) fn publish(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let mut temp = tempfile::Builder::new()
            .prefix(super::TEMP)
            .rand_bytes(16)
            .tempfile_in(&self.root)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist(self.root.join(name))?;
        Ok(())
    }
}
