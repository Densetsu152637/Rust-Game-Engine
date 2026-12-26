//! Per-camera shadow selection and submission-scoped atlas reuse.

mod timing;

use super::{ScenePipeline, names};
use crate::feature::{ResolvedFeatures, Stage};
use crate::lighting::ViewLighting;
use crate::shadows::{ShadowRenderView, ShadowStats};
use crate::visibility::MeshVisibility;
use crate::{GpuMesh, SceneMesh, ViewId};
use glam::{Mat4, Vec3};
use std::sync::{Arc, Weak};
use timing::Timer;

impl ScenePipeline {
    /// Opt into shadow culling and static atlas reuse for views with visibility
    /// metadata. Off by default. Bounds must enclose the shadow geometry too.
    pub fn set_shadow_culling(&mut self, enabled: bool) {
        self.shadow_culling = enabled;
    }

    /// Built-in shadow draws by tile (in shadow view order) for the last
    /// submitted shadow stage, including frames aborted after submission.
    pub fn shadow_stats(&self, view: ViewId) -> Option<&ShadowStats> {
        self.views.get(&view)?.shadow_work.last.as_ref()
    }
}

struct Caster {
    geometry: Weak<GpuMesh>,
    casts: bool,
    model: Mat4,
    bounds: Option<([f32; 3], [f32; 3])>,
}

impl PartialEq for Caster {
    fn eq(&self, other: &Self) -> bool {
        self.geometry.ptr_eq(&other.geometry)
            && self.casts == other.casts
            && self.model == other.model
            && self.bounds == other.bounds
    }
}

#[derive(Default)]
pub(super) struct ShadowWork {
    // Aligned with the uploaded opaque instances, including non-casters.
    casters: Vec<Caster>,
    views: Vec<ShadowRenderView>,
    atlas: Option<wgpu::TextureView>,
    valid: bool,
    eligible: bool,
    pending: ShadowStats,
    last: Option<ShadowStats>,
    timer: Option<Timer>,
}

impl ShadowWork {
    pub(super) fn prepare(
        &mut self,
        meshes: &[SceneMesh<'_>],
        visibility: Option<&[MeshVisibility]>,
        sources: Option<Vec<usize>>,
        enabled: bool,
    ) {
        self.pending.tiles.clear();
        self.pending.reused = false;
        self.pending.fallback = None;
        self.eligible = false;
        let (Some(input), Some(sources)) = (visibility, sources) else {
            self.pending.fallback = enabled.then_some(if visibility.is_none() {
                "missing mesh visibility"
            } else {
                "mixed cast flags in an instanced batch"
            });
            self.casters.clear();
            self.valid = false;
            return;
        };
        self.valid &= self.casters.len() == sources.len();
        self.casters.truncate(sources.len());
        for (index, source) in sources.into_iter().enumerate() {
            let mesh = &meshes[source];
            let meta = &input[source];
            let geometry = meta.shadow_mesh.as_ref().unwrap_or(&mesh.mesh);
            if !immutable(geometry) {
                self.pending.fallback = Some("mutable shadow geometry");
                self.valid = false;
                return;
            }
            let current = Caster {
                casts: mesh.params.cast_shadows,
                geometry: Arc::downgrade(geometry),
                model: mesh.world_from_local,
                bounds: meta.bounds,
            };
            if let Some(slot) = self.casters.get_mut(index) {
                self.valid &= *slot == current;
                *slot = current;
            } else {
                self.casters.push(current);
            }
        }
        self.eligible = true;
    }

    pub(super) fn begin(
        &mut self,
        lighting: &ViewLighting,
        features: &ResolvedFeatures,
        encoder: &mut wgpu::CommandEncoder,
    ) {
        if let Some(timer) = &self.timer {
            timer.begin(encoder);
        }
        let draws = &lighting.draws;
        if self.eligible && !exclusive(features) {
            self.pending.fallback = Some("additional or disabled shadow writer");
            self.eligible = false;
        }
        self.eligible &= !draws.is_empty();
        let atlas = lighting.atlas().layer_views.first();
        self.pending.reused = self.eligible
            && self.valid
            && self.views.as_slice() == draws.as_slice()
            && self.atlas.as_ref() == atlas;
        self.valid = false;
        self.pending.tiles.resize(draws.len(), Default::default());
        if !self.pending.reused {
            lighting.clear_shadows(encoder);
            self.atlas = atlas.filter(|_| self.eligible).cloned();
            self.views.clear();
            if self.eligible {
                self.views.extend_from_slice(draws);
            }
        }
    }

    pub(super) fn reused(&self) -> bool {
        self.pending.reused
    }

    pub(super) fn selection(&self, clip: Mat4) -> Option<impl Fn(u32) -> bool + '_> {
        self.eligible
            .then_some(move |index| self.visible(index, clip))
    }

    fn visible(&self, instance: u32, clip: Mat4) -> bool {
        let Some(caster) = self.casters.get(instance as usize) else {
            return true;
        };
        caster.bounds.is_none_or(|(min, max)| {
            intersects(clip, caster.model, Vec3::from(min), Vec3::from(max))
        })
    }

    pub(super) fn record(&mut self, index: u32, stats: crate::DrawStats) {
        self.pending.tiles[index as usize] = stats;
    }

    pub(super) fn submitted(&mut self) {
        self.valid = self.eligible;
        let last = self.last.get_or_insert_with(Default::default);
        std::mem::swap(&mut self.pending, last);
        if let Some(timer) = &mut self.timer {
            timer.ready = true;
        }
    }
}

fn exclusive(features: &ResolvedFeatures) -> bool {
    features.is_enabled(names::SHADOWS)
        && !features.states.iter().any(|state| {
            state.stage == Stage::Shadow && state.runs() && state.name != names::SHADOWS
        })
}

// A retained Weak prevents in-place replacement through Arc::get_mut and does
// not keep GPU buffers alive. Reject public buffers that could be GPU-written.
fn immutable(mesh: &GpuMesh) -> bool {
    mesh.vertex.usage() == wgpu::BufferUsages::VERTEX
        && mesh
            .index
            .as_ref()
            .is_none_or(|buffer| buffer.usage() == wgpu::BufferUsages::INDEX)
}

// Reject only if every corner lies strictly outside one homogeneous plane.
// Bound rounding by the sum of absolute products through both shader matvecs,
// including cancellation in large translated worlds. Never divide by w.
fn intersects(clip: Mat4, model: Mat4, min: Vec3, max: Vec3) -> bool {
    if !min.is_finite() || !max.is_finite() || !min.cmple(max).all() {
        return true;
    }
    let extent = min.abs().max(max.abs()).extend(1.0);
    let absolute = |m: Mat4| {
        Mat4::from_cols(
            m.x_axis.abs(),
            m.y_axis.abs(),
            m.z_axis.abs(),
            m.w_axis.abs(),
        )
    };
    let scale = (absolute(clip) * (absolute(model) * extent)).max_element();
    if !scale.is_finite() || !clip.is_finite() || !model.is_finite() {
        return true;
    }
    let margin = scale.max(1.0) * (64.0 * f32::EPSILON);
    let mut outside = [true; 6];
    for x in [min.x, max.x] {
        for y in [min.y, max.y] {
            for z in [min.z, max.z] {
                let p = clip * (model * Vec3::new(x, y, z).extend(1.0));
                if !p.is_finite() {
                    return true;
                }
                let planes = [p.w + p.x, p.w - p.x, p.w + p.y, p.w - p.y, p.z, p.w - p.z];
                for (reject, distance) in outside.iter_mut().zip(planes) {
                    *reject &= distance < -margin;
                }
                if !outside.contains(&true) {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FeatureOverrides, builtin_registry};

    #[test]
    fn reject_only_separated_boxes_in_webgpu_clip_space() {
        let test = |center: Vec3| {
            intersects(
                Mat4::IDENTITY,
                Mat4::from_translation(center),
                Vec3::splat(-0.25),
                Vec3::splat(0.25),
            )
        };
        for center in [Vec3::X, -Vec3::X, Vec3::Y, -Vec3::Y, Vec3::Z] {
            assert!(!test(center * 1.3));
            assert!(test(center * 1.25));
        }
        assert!(!test(Vec3::NEG_Z * 0.3));
        assert!(test(Vec3::NEG_Z * 0.25));
        assert!(test(Vec3::new(1.250001, 0.0, 0.5)));
        assert!(test(Vec3::NAN));
        assert!(intersects(
            Mat4::IDENTITY,
            Mat4::IDENTITY,
            Vec3::ONE,
            Vec3::ZERO
        ));
    }

    #[test]
    fn light_space_selection_retains_near_crossings_and_reflected_casters() {
        let clip = glam::camera::rh::proj::directx::perspective(1.0, 1.0, 0.1, 100.0);
        let model = Mat4::from_scale(Vec3::new(-1.0, 3.0, 1.0));
        let visible = |position| {
            intersects(
                clip,
                Mat4::from_translation(position) * model,
                Vec3::NEG_ONE,
                Vec3::ONE,
            )
        };
        assert!(visible(Vec3::ZERO));
        assert!(visible(Vec3::new(0.0, 4.0, -3.0)));
        assert!(!visible(Vec3::new(20.0, 4.0, -3.0)));
        assert!(!visible(Vec3::new(0.0, 0.0, 3.0)));
    }

    #[test]
    fn another_shadow_writer_and_missing_metadata_force_redraw() {
        let mut features = builtin_registry()
            .unwrap()
            .resolve(&FeatureOverrides::default());
        assert!(exclusive(&features));
        let mut custom = features.get(names::SHADOWS).unwrap().clone();
        custom.name = "custom.caster".into();
        features.states.push(custom);
        assert!(!exclusive(&features));

        let mut work = ShadowWork::default();
        work.prepare(&[], None, None, true);
        assert!(work.selection(Mat4::IDENTITY).is_none());
        work.submitted();
        let report = work.last.unwrap();
        assert!(!report.reused);
        assert!(report.fallback.is_some());
    }
}
