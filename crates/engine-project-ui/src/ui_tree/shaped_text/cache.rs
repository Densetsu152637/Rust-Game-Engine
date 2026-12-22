//! The request cache and the atlas page snapshots of the shaping backend.
use crate::{Result, content::Texture, ui_tree::markup::text_error};
use engine_text::{AtlasConfig, GlyphAtlas, GlyphQuad};
use std::{collections::HashMap, sync::Arc};

/// Cached shaped or laid-out requests per cache; a full cache drops its least recently
/// used quarter, so a working set below this size is never evicted.
pub(super) const MAX_CACHED_REQUESTS: usize = 512;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Key {
    /// Atlas kind of laid-out quads; shaping ignores it (always `false`).
    pub(super) sdf: bool,
    pub(super) text: String,
    pub(super) markup: bool,
    pub(super) family: String,
    pub(super) px: u32,
    pub(super) color: [u32; 4],
    pub(super) width: Option<u32>,
    pub(super) align: u8,
}

/// Glyph quads of one request and the atlas pages (with generations) they use.
pub(super) struct Laid {
    pub(super) quads: Vec<GlyphQuad>,
    pub(super) pages: Vec<(u32, u64)>,
}

struct Snapshot {
    generation: u64,
    texture: Arc<Texture>,
}

/// One glyph atlas and the published snapshots of its pages.
pub(super) struct Pages {
    pub(super) atlas: GlyphAtlas,
    snapshots: Vec<Snapshot>,
}

impl Pages {
    pub(super) fn new(config: AtlasConfig) -> Result<Self> {
        Ok(Self {
            atlas: GlyphAtlas::new(config).map_err(text_error)?,
            snapshots: Vec::new(),
        })
    }

    /// Re-publish the snapshot of every page that changed since the last call;
    /// returns how many were published.
    pub(super) fn sync(&mut self) -> u64 {
        let dirty: Vec<u32> = self.atlas.take_dirty().iter().map(|d| d.page).collect();
        let mut uploads = 0;
        for (index, page) in self.atlas.pages().iter().enumerate() {
            let stale = self.snapshots.get(index).is_none_or(|s| {
                s.generation != page.generation() || dirty.contains(&(index as u32))
            });
            if !stale {
                continue;
            }
            let snapshot = Snapshot {
                generation: page.generation(),
                texture: Arc::new(Texture {
                    width: page.size(),
                    height: page.size(),
                    pixels: page.pixels().to_vec(),
                }),
            };
            uploads += 1;
            match self.snapshots.get_mut(index) {
                Some(slot) => *slot = snapshot,
                None => self.snapshots.push(snapshot),
            }
        }
        uploads
    }

    pub(super) fn textures(&self) -> Vec<Arc<Texture>> {
        self.snapshots.iter().map(|s| s.texture.clone()).collect()
    }

    /// Whether every page a laid-out request used is unchanged.
    pub(super) fn is_current(&self, laid: &Laid) -> bool {
        laid.pages.iter().all(|(page, generation)| {
            self.atlas
                .pages()
                .get(*page as usize)
                .is_some_and(|p| p.generation() == *generation)
        })
    }
}

/// Request cache with least-recently-used eviction in batches: when full, the oldest
/// quarter is dropped at once, so one scan is paid per `MAX_CACHED_REQUESTS / 4` misses.
pub(super) struct RequestCache<V> {
    entries: HashMap<Key, (V, u64)>,
    clock: u64,
}

impl<V: Clone> RequestCache<V> {
    pub(super) fn new() -> Self {
        Self {
            entries: HashMap::new(),
            clock: 0,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }

    pub(super) fn clear(&mut self) {
        self.entries.clear();
    }

    /// The cached value, marked as used now.
    pub(super) fn get(&mut self, key: &Key) -> Option<V> {
        self.clock += 1;
        let clock = self.clock;
        let (value, used) = self.entries.get_mut(key)?;
        *used = clock;
        Some(value.clone())
    }

    pub(super) fn insert(&mut self, key: Key, value: V) {
        if self.entries.len() >= MAX_CACHED_REQUESTS && !self.entries.contains_key(&key) {
            let mut stamps: Vec<u64> = self.entries.values().map(|(_, used)| *used).collect();
            let cut = stamps.len() / 4;
            let (_, &mut oldest_kept, _) = stamps.select_nth_unstable(cut);
            self.entries.retain(|_, (_, used)| *used >= oldest_kept);
        }
        self.clock += 1;
        self.entries.insert(key, (value, self.clock));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: usize) -> Key {
        Key {
            sdf: false,
            text: n.to_string(),
            markup: false,
            family: "ui".into(),
            px: 0,
            color: [0; 4],
            width: None,
            align: 0,
        }
    }

    #[test]
    fn a_full_request_cache_drops_only_its_least_recently_used_quarter() {
        let mut cache = RequestCache::<usize>::new();
        for n in 0..MAX_CACHED_REQUESTS {
            cache.insert(key(n), n);
        }
        assert_eq!(cache.len(), MAX_CACHED_REQUESTS);
        // A hot entry used after the others were inserted outlives the eviction.
        assert_eq!(cache.get(&key(0)), Some(0));
        cache.insert(key(MAX_CACHED_REQUESTS), MAX_CACHED_REQUESTS);
        let dropped = MAX_CACHED_REQUESTS / 4;
        assert_eq!(cache.len(), MAX_CACHED_REQUESTS - dropped + 1);
        assert_eq!(cache.get(&key(0)), Some(0), "recently used entry kept");
        assert_eq!(cache.get(&key(1)), None, "oldest entries dropped");
        assert_eq!(cache.get(&key(dropped + 1)), Some(dropped + 1));
        assert_eq!(
            cache.get(&key(MAX_CACHED_REQUESTS)),
            Some(MAX_CACHED_REQUESTS)
        );
        // Replacing a key in a full cache evicts nothing.
        while cache.len() < MAX_CACHED_REQUESTS {
            cache.insert(key(10_000 + cache.len()), 0);
        }
        cache.insert(key(0), 7);
        assert_eq!(cache.len(), MAX_CACHED_REQUESTS);
        assert_eq!(cache.get(&key(0)), Some(7));
    }
}
