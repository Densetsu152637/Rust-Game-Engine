//! Keep coarse levels pinned and admit the largest projected requests first.

use super::{Arc, AtomicBool, Ordering, Result, Texture, TextureResidencyStats, address, ensure};
use std::collections::{HashMap, HashSet};

#[cfg(test)]
mod tests;

const COARSE_EDGE: u32 = 128;
const CLOSE_FRACTION: f32 = 0.5;

pub(super) trait Backend {
    type Image;
    fn allocate(&self, size: [u32; 2]) -> Result<Self::Image>;
    fn write(&self, image: &Self::Image, row: u32, data: &[u8]) -> Result<()>;
    fn fence(&self) -> Arc<AtomicBool>;
    fn drain(&self) -> Result<()>;
    fn release(&self, image: Self::Image);
}

pub(super) struct Request<'a> {
    pub source: &'a Arc<Texture>,
    pub fraction: f32,
}

struct Detail<T> {
    image: T,
    written: usize,
}

struct Entry<T> {
    source: Arc<Texture>,
    coarse: T,
    detail: Option<Detail<T>>,
}

impl<T> Entry<T> {
    fn sharp(&self) -> Option<&T> {
        self.detail
            .as_ref()
            .filter(|d| d.written == self.source.pixels.len())
            .map(|d| &d.image)
    }
}

struct Retirement<T> {
    done: Arc<AtomicBool>,
    bytes: usize,
    images: Vec<T>,
}

pub(in crate::renderer::scene3d) struct Cache<T> {
    budget: usize,
    upload: usize,
    entries: HashMap<usize, Entry<T>>,
    retired: Vec<Retirement<T>>,
    pub(super) stats: TextureResidencyStats,
    pub(super) writes: usize,
}

impl<T> Cache<T> {
    pub(super) fn new(budget: usize, upload: usize) -> Result<Self> {
        ensure!(budget > 0 && upload > 0, "empty material streaming budget");
        Ok(Self {
            budget,
            upload,
            entries: HashMap::new(),
            retired: Vec::new(),
            stats: TextureResidencyStats::default(),
            writes: 0,
        })
    }

    pub(super) fn mip(&self, key: usize) -> Option<u32> {
        let entry = self.entries.get(&key)?;
        if entry.sharp().is_some() {
            return Some(0);
        }
        let [width, height] = coarse_size(&entry.source);
        let full = entry.source.width.max(entry.source.height);
        Some(full.ilog2() - width.max(height).ilog2())
    }

    pub(super) fn selected(&self, key: usize) -> &T {
        let entry = &self.entries[&key];
        entry.sharp().unwrap_or(&entry.coarse)
    }

    pub(super) fn update(
        &mut self,
        backend: &impl Backend<Image = T>,
        requests: &mut [Request<'_>],
    ) -> Result<()> {
        requests.sort_by(|a, b| b.fraction.total_cmp(&a.fraction));
        let mut live = HashSet::new();
        let mut remaining = self.budget;
        let mut transfer = self.upload;
        for request in requests.iter() {
            let source = request.source;
            let key = address(source);
            if !live.insert(key) {
                continue;
            }
            let bytes = coarse_bytes(source)?;
            ensure!(bytes <= remaining, "coarse material set exceeds residency");
            remaining -= bytes;
            if !self.entries.contains_key(&key) {
                ensure!(bytes <= transfer, "initial mips exceed upload budget");
                transfer -= bytes;
            }
        }

        // Select independently of completion order. A cancelled upload cannot
        // be published later, even if the same source immediately returns.
        let coarse = self.budget - remaining;
        let mut wanted = HashSet::new();
        for request in requests.iter() {
            let source = request.source;
            let bytes = source.pixels.len();
            if request.fraction >= CLOSE_FRACTION
                && source.width.max(source.height) > COARSE_EDGE
                && bytes <= remaining
                && source.width as usize * 4 <= self.upload
                && wanted.insert(address(source))
            {
                remaining -= bytes;
            }
        }
        self.retire(backend, &live, &wanted);
        self.stats = TextureResidencyStats {
            retiring_bytes: self.retired.iter().map(|r| r.bytes).sum(),
            ..Default::default()
        };
        self.writes = 0;

        let active: usize = self
            .entries
            .values()
            .filter(|e| e.detail.is_some())
            .map(|e| e.source.pixels.len())
            .sum();
        // Only a new pinned set can require a wait. Optional detail always defers.
        if self.stats.retiring_bytes > self.budget - coarse - active {
            backend.drain()?;
            for retirement in self.retired.drain(..) {
                for image in retirement.images {
                    backend.release(image);
                }
            }
            self.stats.retiring_bytes = 0;
        }
        self.stats.committed_bytes = active + coarse + self.stats.retiring_bytes;
        for request in requests.iter() {
            self.pin(backend, request.source)?;
        }
        for request in requests {
            let key = address(request.source);
            if live.remove(&key) {
                self.advance(backend, request.source, wanted.contains(&key))?;
            }
        }
        Ok(())
    }

    fn retire(
        &mut self,
        backend: &impl Backend<Image = T>,
        live: &HashSet<usize>,
        wanted: &HashSet<usize>,
    ) {
        let completed = self
            .retired
            .extract_if(.., |r| r.done.load(Ordering::Acquire));
        for retirement in completed {
            for image in retirement.images {
                backend.release(image);
            }
        }
        let mut images = Vec::new();
        let mut bytes = 0;
        for (key, entry) in &mut self.entries {
            if !wanted.contains(key)
                && let Some(detail) = entry.detail.take()
            {
                images.push(detail.image);
                bytes += entry.source.pixels.len();
            }
        }
        for (_, entry) in self.entries.extract_if(|key, _| !live.contains(key)) {
            let [width, height] = coarse_size(&entry.source);
            bytes += width as usize * height as usize * 4;
            images.push(entry.coarse);
        }
        if !images.is_empty() {
            self.retired.push(Retirement {
                done: backend.fence(),
                bytes,
                images,
            });
        }
    }

    fn pin(&mut self, backend: &impl Backend<Image = T>, source: &Arc<Texture>) -> Result<()> {
        let slot = self.entries.entry(address(source));
        if let std::collections::hash_map::Entry::Vacant(slot) = slot {
            let size = coarse_size(source);
            let data = downsample(source, size);
            let coarse = backend.allocate(size)?;
            backend.write(&coarse, 0, &data)?;
            self.stats.uploaded_bytes += data.len();
            self.stats.allocations += 1;
            self.writes += 1;
            slot.insert(Entry {
                source: source.clone(),
                coarse,
                detail: None,
            });
        }
        Ok(())
    }

    fn advance(
        &mut self,
        backend: &impl Backend<Image = T>,
        source: &Arc<Texture>,
        wanted: bool,
    ) -> Result<()> {
        let Some(entry) = self.entries.get_mut(&address(source)) else {
            return Ok(());
        };
        if source.width.max(source.height) <= COARSE_EDGE {
            self.stats.sharp += 1;
            return Ok(());
        }
        let stride = source.width as usize * 4;
        let available = self.upload - self.stats.uploaded_bytes;
        let bytes = source.pixels.len();
        if entry.detail.is_none()
            && wanted
            && bytes <= self.budget - self.stats.committed_bytes
            && available >= stride
        {
            entry.detail = Some(Detail {
                image: backend.allocate([source.width, source.height])?,
                written: 0,
            });
            self.stats.committed_bytes += bytes;
            self.stats.allocations += 1;
        }
        if let Some(detail) = &mut entry.detail {
            let start = detail.written;
            let count = (available / stride * stride).min(bytes - start);
            if count > 0 {
                let data = &source.pixels[start..start + count];
                backend.write(&detail.image, (start / stride) as u32, data)?;
                detail.written += count;
                self.stats.uploaded_bytes += count;
                self.writes += 1;
            }
        }
        if entry.sharp().is_some() {
            self.stats.sharp += 1;
        } else {
            self.stats.coarse += 1;
        }
        Ok(())
    }
}

fn coarse_size(source: &Texture) -> [u32; 2] {
    let mut size = [source.width, source.height];
    while size[0].max(size[1]) > COARSE_EDGE {
        size = size.map(|edge| (edge / 2).max(1));
    }
    size
}

fn coarse_bytes(source: &Texture) -> Result<usize> {
    let bytes = (source.width as usize)
        .checked_mul(source.height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    ensure!(
        !source.pixels.is_empty() && bytes == Some(source.pixels.len()),
        "missing or malformed material mip"
    );
    let [width, height] = coarse_size(source);
    Ok(width as usize * height as usize * 4)
}

fn downsample(source: &Texture, [width, height]: [u32; 2]) -> Vec<u8> {
    let mut output = Vec::with_capacity(width as usize * height as usize * 4);
    let center = |i: u32, input: u32, output: u32| {
        (u64::from(2 * i + 1) * u64::from(input) / u64::from(2 * output)) as usize
    };
    for y in 0..height {
        let row = center(y, source.height, height) * source.width as usize;
        for x in 0..width {
            let start = (row + center(x, source.width, width)) * 4;
            output.extend_from_slice(&source.pixels[start..start + 4]);
        }
    }
    output
}
