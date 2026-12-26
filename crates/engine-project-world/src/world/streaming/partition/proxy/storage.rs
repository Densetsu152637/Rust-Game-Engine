//! A dedicated host-owned directory. No project path becomes a cache path.
use super::codec;
use blake3::Hash;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const MAX_FILES: usize = 256;
const TEMP: &str = ".hlod-tmp-";

pub(super) struct Storage {
    root: PathBuf,
    limit: u64,
    _lock: File,
}

fn regular(path: &Path, lock: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(lock).create(lock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || linked(&metadata) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(file)
}

fn linked(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    metadata.is_symlink()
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
        let metadata = root.symlink_metadata()?;
        if !metadata.is_dir() || linked(&metadata) || metadata.permissions().readonly() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let root = root.canonicalize()?;
        let lock = regular(&root.join(".hlod-lock"), true)?;
        lock.try_lock().map_err(io::Error::other)?;
        let storage = Self {
            root,
            limit,
            _lock: lock,
        };
        storage.reserve(0)?;
        Ok(storage)
    }

    fn check_root(&self) -> io::Result<()> {
        if linked(&self.root.symlink_metadata()?) || self.root.canonicalize()? != self.root {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(())
    }

    pub(super) fn read(&self, key: Hash) -> io::Result<Vec<u8>> {
        self.check_root()?;
        let file = regular(&self.root.join(format!("{key}.hlod")), false)?;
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
        self.check_root()?;
        let mut files = Vec::new();
        let mut total = incoming;
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.strip_prefix(TEMP).is_some_and(|id| {
                id.len() == 16 && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
            }) {
                fs::remove_file(entry.path())?;
            } else if owned(&name) {
                let metadata = fs::symlink_metadata(entry.path())?;
                if linked(&metadata) || !metadata.is_file() || files.len() >= MAX_FILES {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                total = total
                    .checked_add(metadata.len())
                    .ok_or(io::ErrorKind::InvalidData)?;
                files.push((metadata.modified()?, entry.path(), metadata.len()));
            }
        }
        files.sort_unstable_by(|a, b| b.cmp(a));
        while total > self.limit || (incoming > 0 && files.len() >= MAX_FILES) {
            let (_, path, size) = files.pop().ok_or(io::ErrorKind::InvalidInput)?;
            fs::remove_file(path)?;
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
        let mut temp = tempfile::Builder::new()
            .prefix(TEMP)
            .rand_bytes(16)
            .tempfile_in(&self.root)?;
        temp.write_all(&codec::encode(key, mesh))?;
        temp.as_file().sync_all()?;
        temp.persist(self.root.join(format!("{key}.hlod")))?;
        #[cfg(unix)]
        File::open(&self.root)?.sync_all()?;
        Ok(size)
    }
}
