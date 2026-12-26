//! A dedicated host-owned directory. No project path becomes a cache path.
#[cfg(not(unix))]
mod native;
#[cfg(unix)]
mod unix;

use super::codec;
use blake3::Hash;
#[cfg(not(unix))]
use native::Directory;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
#[cfg(unix)]
use unix::Directory;

const MAX_FILES: usize = 256;
const TEMP: &str = ".hlod-tmp-";

pub(super) struct Storage {
    root: Directory,
    limit: u64,
    _lock: File,
}

fn owned(name: &str) -> bool {
    name.strip_suffix(".hlod")
        .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

impl Storage {
    pub(super) fn open(root: &Path, limit: u64) -> io::Result<Self> {
        if limit == 0 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let root = Directory::open(root)?;
        let lock = root.regular(".hlod-lock", true)?;
        lock.try_lock().map_err(io::Error::other)?;
        let storage = Self {
            root,
            limit,
            _lock: lock,
        };
        storage.reserve(0)?;
        Ok(storage)
    }

    pub(super) fn read(&self, key: Hash) -> io::Result<Vec<u8>> {
        let file = self.root.regular(&format!("{key}.hlod"), false)?;
        let size = file.metadata()?.len();
        if size > self.limit.min(codec::MAX_BYTES) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut bytes = Vec::with_capacity(size as usize);
        file.take(size).read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    // Account for the complete temporary file before the first write. The
    // lifetime lock ensures no other cache instance reserves those same bytes.
    fn reserve(&self, incoming: u64) -> io::Result<()> {
        let mut files = Vec::new();
        let mut total = incoming;
        self.root.visit(|name| {
            if name.strip_prefix(TEMP).is_some_and(|id| {
                id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }) {
                self.root.remove(name)?;
            } else if owned(name) {
                let metadata = self.root.regular(name, false)?.metadata()?;
                if files.len() >= MAX_FILES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                total = total
                    .checked_add(metadata.len())
                    .ok_or(io::ErrorKind::InvalidData)?;
                files.push((metadata.modified()?, name.to_owned(), metadata.len()));
            }
            Ok(())
        })?;
        files.sort_unstable_by(|a, b| b.cmp(a));
        while total > self.limit || (incoming > 0 && files.len() >= MAX_FILES) {
            let (_, path, size) = files.pop().ok_or(io::ErrorKind::InvalidInput)?;
            self.root.remove(&path)?;
            total -= size;
        }
        Ok(())
    }

    pub(super) fn write(&self, key: Hash, mesh: &crate::content::Mesh) -> io::Result<u64> {
        let size = codec::encoded_size(mesh) as u64;
        if size > self.limit {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.reserve(size)?;
        self.root
            .publish(&format!("{key}.hlod"), &codec::encode(key, mesh))?;
        Ok(size)
    }
}
