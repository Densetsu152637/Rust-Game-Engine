//! Versioned GPU-ready ranges. Call from an I/O worker, outside device submission.
mod encode;
mod layout;

use crate::{Error, Project, Result, schema::confined_file};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;

pub use encode::cook;
pub use layout::{Chunk, Layout, Stream, WINDOW};

const HEADER: usize = 1024;
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Header {
    version: u32,
    source: [u8; 32],
    layout: Layout,
}

fn invalid() -> Error {
    Error::new("asset.pack.invalid", "Invalid graphics pack or range")
}

fn filename(id: &str) -> String {
    format!("graphics-{}.pack", blake3::hash(id.as_bytes()))
}

fn source(project: &Project, id: &str) -> Result<(PathBuf, &'static str, u64)> {
    let path = project.resolve_asset_kind(id, &["texture", "mesh"])?;
    let mounted = project.content_roots.asset(id);
    let asset = mounted
        .as_ref()
        .or_else(|| project.assets.get(id))
        .ok_or_else(invalid)?;
    match asset.kind.as_str() {
        "texture" => Ok((path, "texture", 128 * 1024 * 1024)),
        "mesh" => Ok((path, "mesh", 64 * 1024 * 1024)),
        _ => Err(invalid()),
    }
}

/// Open file with validated metadata. No decoded asset or staging storage is retained.
pub struct Pack {
    file: File,
    header: Header,
    chunks: Vec<Chunk>,
    hashes: Vec<u8>,
}

impl Pack {
    /// Check local or mounted source freshness with a bounded streaming hash.
    ///
    /// # Errors
    /// Fails on unknown IDs, stale sources, unsupported layouts and I/O errors.
    pub fn open(project: &Project, id: &str) -> Result<Self> {
        let (path, kind, limit) = source(project, id)?;
        let file = File::open(path)?;
        let mut hasher = blake3::Hasher::new();
        if std::io::copy(&mut file.take(limit + 1), &mut hasher)? > limit {
            return Err(invalid());
        }
        Self::read_index(project, id, kind, *hasher.finalize().as_bytes())
    }

    /// Reopen using a trusted source digest for the current asset generation.
    /// Invalidate that digest on edits, mount replacement and package changes.
    ///
    /// # Errors
    /// Fails on unresolved sources, digest mismatch, invalid metadata or I/O errors.
    pub fn open_known(project: &Project, id: &str, digest: [u8; 32]) -> Result<Self> {
        let (_, kind, _) = source(project, id)?;
        Self::read_index(project, id, kind, digest)
    }

    fn read_index(project: &Project, id: &str, kind: &str, digest: [u8; 32]) -> Result<Self> {
        let path = confined_file(&project.root, filename(id).as_ref())?;
        let mut file = File::open(path)?;
        let stat = file.metadata()?;
        if !stat.is_file() {
            return Err(invalid());
        }
        let mut bytes = [0; HEADER];
        file.read_exact(&mut bytes)?;
        let (check, metadata) = bytes.split_at(32);
        if blake3::hash(metadata).as_bytes() != check {
            return Err(invalid());
        }
        let header: Header = serde_json::from_slice(metadata)?;
        if header.version != VERSION || header.source != digest {
            return Err(Error::new("asset.pack.stale", "Recook graphics asset"));
        }
        header.layout.check(kind)?;
        let chunks = header.layout.chunks();
        let end = layout::end(&chunks)?;
        let hash_bytes = chunks.len() * 32;
        if stat.len() != end + hash_bytes as u64 + 32 {
            return Err(invalid());
        }
        file.seek(SeekFrom::Start(end))?;
        let mut hashes = vec![0; hash_bytes];
        file.read_exact(&mut hashes)?;
        let mut expected = [0; 32];
        file.read_exact(&mut expected)?;
        if index_hash(&bytes, &hashes) != expected {
            return Err(invalid());
        }
        Ok(Self {
            file,
            header,
            chunks,
            hashes,
        })
    }

    /// Source BLAKE3 digest for generation-aware scheduling.
    pub fn digest(&self) -> [u8; 32] {
        self.header.source
    }

    /// Validated asset metadata.
    pub fn layout(&self) -> Layout {
        self.header.layout
    }

    /// Allocated chunk descriptors and checksum table bytes.
    pub fn metadata_bytes(&self) -> usize {
        self.chunks.capacity() * size_of::<Chunk>() + self.hashes.capacity()
    }

    /// Canonical requests in file order. Select mip or buffer by stream.
    pub fn chunks(&self) -> &[Chunk] {
        &self.chunks
    }

    /// Fill only the returned prefix. Discard staging contents on error.
    ///
    /// # Errors
    /// Rejects unknown indices, short destinations, failed reads and digest mismatches.
    pub fn read<'a>(&mut self, index: usize, staging: &'a mut [u8]) -> Result<&'a [u8]> {
        let chunk = self.chunks.get(index).ok_or_else(invalid)?;
        let output = staging
            .get_mut(..chunk.bytes as usize)
            .ok_or_else(invalid)?;
        self.file.seek(SeekFrom::Start(chunk.file_offset))?;
        self.file.read_exact(output)?;
        if blake3::hash(output).as_bytes() != &self.hashes[index * 32..][..32] {
            return Err(invalid());
        }
        Ok(output)
    }
}

fn index_hash(header: &[u8], hashes: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(header);
    hasher.update(hashes);
    *hasher.finalize().as_bytes()
}

#[cfg(test)]
mod tests;
