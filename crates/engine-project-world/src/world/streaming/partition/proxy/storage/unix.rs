//! Resolve once, component by component. Never reopen by the original path.
use rustix::fs::{AtFlags, Dir, Mode, OFlags, open, openat, renameat, unlinkat};
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path};

pub(super) struct Directory(File);

impl Directory {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW;
        let start = if path.is_absolute() { "/" } else { "." };
        let mut directory = open(start, flags, Mode::empty())?;
        let mut named = false;
        for component in path.components() {
            match component {
                Component::RootDir | Component::CurDir => continue,
                Component::Normal(name) => {
                    directory = openat(&directory, name, flags, Mode::empty())?;
                    named = true;
                }
                _ => return Err(io::ErrorKind::InvalidInput.into()),
            }
        }
        let file = File::from(directory);
        if !named || file.metadata()?.permissions().readonly() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(Self(file))
    }

    pub(super) fn regular(&self, name: &str, lock: bool) -> io::Result<File> {
        let flags = if lock {
            OFlags::RDWR | OFlags::CREATE
        } else {
            OFlags::RDONLY
        };
        let file = File::from(openat(
            &self.0,
            name,
            flags | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::RUSR | Mode::WUSR,
        )?);
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.nlink() != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(file)
    }

    pub(super) fn visit(&self, mut visit: impl FnMut(&str) -> io::Result<()>) -> io::Result<()> {
        for entry in Dir::read_from(&self.0)? {
            if let Ok(name) = entry?.file_name().to_str() {
                visit(name)?;
            }
        }
        Ok(())
    }

    pub(super) fn remove(&self, name: &str) -> io::Result<()> {
        unlinkat(&self.0, name, AtFlags::empty()).map_err(Into::into)
    }

    pub(super) fn publish(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let nonce = RandomState::new().hash_one(name);
        let temp = format!("{}{nonce:016x}", super::TEMP);
        let mut file = File::from(openat(
            &self.0,
            temp.as_str(),
            OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )?);
        let result = file
            .write_all(bytes)
            .and_then(|_| file.sync_all())
            .and_then(|_| renameat(&self.0, temp.as_str(), &self.0, name).map_err(Into::into));
        if let Err(error) = result {
            self.remove(&temp)?;
            return Err(error);
        }
        self.0.sync_all()
    }
}
