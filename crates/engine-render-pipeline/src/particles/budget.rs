//! View-local coverage estimates. Pool contents stay on the GPU.

use super::{MAX_EMITTERS, ParticleEmitter};
use crate::view::ViewData;
use glam::Vec3;
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Opt-in particle scheduling. Unlisted IDs are protected at every budget.
#[derive(Clone, Debug)]
pub struct ParticleBudget {
    /// Share a compute pass across the independent pools of each tick.
    pub batch: bool,
    /// Limit on estimated cosmetic billboard pixels per view, including overlap.
    pub pixels: u64,
    /// Cosmetic emitter IDs and priorities. Larger priorities get first refusal.
    pub cosmetics: BTreeMap<String, u8>,
}

impl ParticleBudget {
    /// Return a mask in draw order and the estimated pixel cost of retained draws.
    /// The validated tick bounds the number of pools by MAX_EMITTERS.
    pub(super) fn select<'a>(
        &self,
        view: &ViewData,
        draws: impl Iterator<Item = (&'a ParticleEmitter, u32)>,
    ) -> ([bool; MAX_EMITTERS], u64) {
        let mut keep = [true; MAX_EMITTERS];
        let mut ranked = [(Reverse(0), 0, 0); MAX_EMITTERS];
        let mut count = 0;
        let mut total = 0u64;
        let camera = view.view_from_world();
        for (index, (emitter, slots)) in draws.enumerate() {
            let center = camera.transform_point3(emitter.position);
            let pixels = coverage(view, center, emitter).saturating_mul(slots.into());
            if let Some(&priority) = self.cosmetics.get(&emitter.id) {
                ranked[count] = (Reverse(priority), index, pixels);
                count += 1;
            } else {
                total = total.saturating_add(pixels);
            }
        }
        // Ties use the existing draw order. Never sort the draws themselves.
        ranked[..count].sort_unstable();
        let mut remaining = self.pixels;
        for &(_, index, pixels) in &ranked[..count] {
            keep[index] = pixels <= remaining;
            if keep[index] {
                remaining -= pixels;
                total = total.saturating_add(pixels);
            }
        }
        (keep, total)
    }
}

// Estimate one quad at the emitter center with the larger endpoint half-size.
// A center behind the eye can still have visible particles. Charge a full view.
fn coverage(view: &ViewData, center: Vec3, emitter: &ParticleEmitter) -> u64 {
    let projection = view.clip_from_view;
    let w = (projection * center.extend(1.0)).w;
    let [width, height] = view.render_size;
    if !w.is_finite() || w <= 0.0 {
        return u64::from(width) * u64::from(height);
    }
    let radius = emitter.size[0].max(emitter.size[1]);
    let span = |size: u32, scale: f32| {
        (size as f32 * (radius * scale.abs() / w).min(1.0)).ceil() as u64
    };
    span(width, projection.x_axis.x).saturating_mul(span(height, projection.y_axis.y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::ViewId;
    use glam::Mat4;

    #[test]
    fn perspective_cost_tracks_the_camera_relative_center() {
        let dims = [64; 2];
        let fov = std::f32::consts::FRAC_PI_2;
        let projection = glam::camera::rh::proj::directx::perspective(fov, 1.0, 0.1, 20.0);
        let camera = Mat4::IDENTITY;
        let mut view = ViewData::new(ViewId::MAIN, camera, projection, dims, dims).unwrap();
        let mut emitter = ParticleEmitter {
            position: -4.0 * Vec3::Z,
            size: [1.0; 2],
            ..Default::default()
        };
        let budget = ParticleBudget {
            pixels: 400,
            batch: true,
            cosmetics: [(emitter.id.clone(), 1)].into(),
        };
        let select = |v: &ViewData, e: &ParticleEmitter| budget.select(v, [(e, 1)].into_iter());
        let before = select(&view, &emitter);
        assert!(before.0[0]);
        emitter.position.z -= 3.0;
        view.world_from_view = Mat4::from_translation(-3.0 * Vec3::Z);
        assert_eq!(select(&view, &emitter), before);
        view.world_from_view = Mat4::from_translation(-5.0 * Vec3::Z);
        assert!(!select(&view, &emitter).0[0]);
    }

    #[test]
    fn priorities_control_admission_only_and_unlisted_cues_survive_zero() {
        let identity = Mat4::IDENTITY;
        let view = ViewData::new(ViewId::MAIN, identity, identity, [64; 2], [64; 2]).unwrap();
        let draws = ["smoke", "warning", "sparks", "dust"].map(|id| ParticleEmitter {
            id: id.into(),
            size: [0.125, 0.25],
            ..Default::default()
        });
        let mut budget = ParticleBudget {
            pixels: 512,
            batch: true,
            cosmetics: BTreeMap::from([
                ("smoke".into(), 1),
                ("dust".into(), 2),
                ("sparks".into(), 2),
            ]),
        };
        let select = |b: &ParticleBudget| b.select(&view, draws.iter().map(|e| (e, 2)));
        let (keep, cost) = select(&budget);
        assert_eq!(&keep[..4], &[false, true, true, false]);
        assert_eq!(cost, 1024);
        budget.pixels = 0;
        let (keep, cost) = select(&budget);
        assert_eq!(&keep[..4], &[false, true, false, false]);
        assert_eq!(cost, 512);
        budget.pixels = u64::MAX;
        assert_eq!(select(&budget).1, 2048);
    }
}
