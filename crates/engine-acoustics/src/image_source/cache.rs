//! One source's listener-independent discovery and bounded selection.

use super::{ImagePath, ImageSourceSettings, MAX_ORDER, discover, validate};
use crate::direct::ListenerFrame;
use crate::math::{self, Vec3};
use crate::{AcousticWorld, ReflectionPath};
use std::cmp::Ordering;
use std::collections::BinaryHeap;

#[derive(PartialEq)]
struct Key {
    snapshot: u64,
    source: [u32; 3],
    settings: ImageSourceSettings,
}

/// One discovery slot. Reuse across listener updates for the same source.
/// Dropping the slot releases the plane and third-order sequence storage.
#[derive(Default)]
pub struct ReflectionCache {
    key: Option<Key>,
    planes: Box<[u32]>,
    triples: Box<[[u32; 3]]>,
    hits: u64,
}

impl ReflectionCache {
    /// Number of searches that reused discovery since construction.
    pub fn hits(&self) -> u64 {
        self.hits
    }

    /// Retained bytes including the inline slot, excluding allocator overhead.
    pub fn retained_bytes(&self) -> usize {
        size_of_val(self) + size_of_val(self.planes.as_ref()) + size_of_val(self.triples.as_ref())
    }

    /// Return the same ordered paths as [`super::image_sources`]. World edits,
    /// source motion or settings changes replace discovery. Listener motion
    /// always recomputes intersections, occlusion, delay, direction and gain.
    pub fn search(
        &mut self,
        world: &AcousticWorld,
        source: Vec3,
        listener: &ListenerFrame,
        settings: &ImageSourceSettings,
    ) -> Vec<ImagePath> {
        let order = settings.order.min(MAX_ORDER);
        if order == 0 || settings.max_paths == 0 {
            self.key = None;
            self.planes = Box::default();
            self.triples = Box::default();
            return Vec::new();
        }
        let key = Key {
            snapshot: world.snapshot,
            source: source.map(f32::to_bits),
            settings: *settings,
        };
        if self.key.as_ref() == Some(&key) {
            self.hits = self.hits.saturating_add(1);
        } else {
            let (planes, triples) = discover(world, source, order, settings.er_rays);
            self.planes = planes.into();
            self.triples = triples.into_iter().collect();
            self.key = Some(key);
        }

        let clusters = world.plane_clusters();
        let direct = math::length(math::sub(source, listener.position));
        let mut best = BinaryHeap::new();
        self.visit(order, |seq| {
            let mut images = [source; MAX_ORDER as usize + 1];
            for (i, &plane) in seq.iter().enumerate() {
                images[i + 1] = clusters[plane as usize].reflect_point(images[i]);
            }
            let images = &images[..=seq.len()];
            if let Some(path) = validate(world, clusters, seq, images, listener, direct, settings) {
                retain(&mut best, settings.max_paths, seq, path);
            }
        });
        let mut paths: Vec<_> = best.into_iter().map(Ranked::into_image_path).collect();
        paths.sort_unstable_by(|a, b| {
            a.path
                .delay_s
                .total_cmp(&b.path.delay_s)
                .then(a.planes.cmp(&b.planes))
        });
        paths
    }

    fn visit(&self, order: u8, mut emit: impl FnMut(&[u32])) {
        for &first in &self.planes {
            emit(&[first]);
            if order >= 2 {
                for &second in &self.planes {
                    if first != second {
                        emit(&[first, second]);
                    }
                }
            }
        }
        for triple in &self.triples {
            emit(triple);
        }
    }
}

// The heap root is the weakest retained path. Compare only the ranking
// fields and preserve lexicographic prefix order for mixed path lengths.
struct Ranked {
    energy: f32,
    planes: [u32; MAX_ORDER as usize],
    path: ReflectionPath,
}

impl Ranked {
    fn sequence(&self) -> &[u32] {
        &self.planes[..usize::from(self.path.order)]
    }

    fn into_image_path(self) -> ImagePath {
        ImagePath {
            planes: self.sequence().to_vec(),
            path: self.path,
        }
    }
}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .energy
            .total_cmp(&self.energy)
            .then_with(|| self.path.delay_s.total_cmp(&other.path.delay_s))
            .then_with(|| self.sequence().cmp(other.sequence()))
    }
}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for Ranked {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for Ranked {}

fn retain(best: &mut BinaryHeap<Ranked>, limit: usize, seq: &[u32], path: ReflectionPath) {
    let mut planes = [0; MAX_ORDER as usize];
    planes[..seq.len()].copy_from_slice(seq);
    let candidate = Ranked {
        energy: path.gains.iter().map(|g| g * g).sum(),
        planes,
        path,
    };
    if best.len() < limit {
        best.push(candidate);
    } else if let Some(mut weakest) = best.peek_mut()
        && candidate < *weakest
    {
        *weakest = candidate;
    }
}
