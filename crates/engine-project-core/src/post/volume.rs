//! Post-processing volumes and their evaluation at a view's camera position.
use super::{
    Blend, BloomOverride, ExposureOverride, GradingOverride, GrainOverride, MAX_BLEND_DISTANCE,
    MAX_VOLUME_EXTENT, PostProcess, TonemapMode, VignetteOverride, invalid, one, within,
};
use crate::Result;
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};

/// The region a volume covers, in the entity's local space (the Transform
/// scales and places it).
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum VolumeShape {
    /// Everywhere.
    #[default]
    Global,
    /// An axis-aligned box of full extents `size`, centred on the origin.
    Box {
        /// Full extents of the box.
        size: [f32; 3],
    },
    /// A sphere centred on the origin.
    Sphere {
        /// Sphere radius.
        radius: f32,
    },
}

/// Overrides of [`PostProcess`] inside a region, blended by distance,
/// priority and weight. Global volumes need no Transform; local ones do.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct PostProcessVolume {
    /// Format version.
    #[serde(default = "one")]
    pub version: u32,
    /// Whether the volume applies.
    pub enabled: bool,
    /// Region of influence.
    pub shape: VolumeShape,
    /// Higher priorities are applied later and so win over lower ones;
    /// ties break by entity ID.
    pub priority: i32,
    /// Metres outside the shape over which the influence fades to zero
    /// (0: a hard edge).
    pub blend_distance: f32,
    /// Overall strength 0..=1.
    pub weight: f32,
    /// Tone mapping override.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tonemap: Option<TonemapMode>,
    /// Exposure overrides.
    #[serde(skip_serializing_if = "ExposureOverride::is_empty")]
    pub exposure: ExposureOverride,
    /// Bloom overrides.
    #[serde(skip_serializing_if = "BloomOverride::is_empty")]
    pub bloom: BloomOverride,
    /// Color grading overrides.
    #[serde(skip_serializing_if = "GradingOverride::is_empty")]
    pub grading: GradingOverride,
    /// Vignette overrides.
    #[serde(skip_serializing_if = "VignetteOverride::is_empty")]
    pub vignette: VignetteOverride,
    /// Film grain overrides.
    #[serde(skip_serializing_if = "GrainOverride::is_empty")]
    pub grain: GrainOverride,
}

impl Default for PostProcessVolume {
    fn default() -> Self {
        Self {
            version: 1,
            enabled: true,
            shape: VolumeShape::Global,
            priority: 0,
            blend_distance: 0.0,
            weight: 1.0,
            tonemap: None,
            exposure: ExposureOverride::default(),
            bloom: BloomOverride::default(),
            grading: GradingOverride::default(),
            vignette: VignetteOverride::default(),
            grain: GrainOverride::default(),
        }
    }
}

impl PostProcessVolume {
    /// Apply every set override to `settings` with influence `t`.
    pub fn apply(&self, settings: &mut PostProcess, t: f32) {
        if let Some(mode) = &self.tonemap {
            settings.tonemap = Blend::blend(&settings.tonemap, mode, t);
        }
        self.exposure.apply(&mut settings.exposure, t);
        self.bloom.apply(&mut settings.bloom, t);
        self.grading.apply(&mut settings.grading, t);
        self.vignette.apply(&mut settings.vignette, t);
        self.grain.apply(&mut settings.grain, t);
    }

    /// Checks the shape, blending and overrides.
    ///
    /// # Errors
    /// Returns `post.volume.invalid` when a field is out of range.
    pub fn validate(&self) -> Result<()> {
        let shape_ok = match self.shape {
            VolumeShape::Global => true,
            VolumeShape::Box { size } => size
                .iter()
                .all(|s| s.is_finite() && *s > 0.0 && *s <= MAX_VOLUME_EXTENT),
            VolumeShape::Sphere { radius } => {
                radius.is_finite() && radius > 0.0 && radius <= MAX_VOLUME_EXTENT
            }
        };
        if self.version != 1
            || !shape_ok
            || !(-1000..=1000).contains(&self.priority)
            || !within(self.blend_distance, 0.0, MAX_BLEND_DISTANCE)
            || !within(self.weight, 0.0, 1.0)
        {
            return Err(invalid(
                "post.volume.invalid",
                "PostProcessVolume requires version 1, a positive shape, priority in -1000..1000, blend_distance in 0..100000 and weight in 0..1",
            ));
        }
        // Every override applied at full strength must be a valid setting.
        let mut probe = PostProcess::default();
        self.apply(&mut probe, 1.0);
        probe.validate()
    }

    /// Whether the volume needs a Transform (any non-global shape).
    pub fn is_local(&self) -> bool {
        !matches!(self.shape, VolumeShape::Global)
    }

    /// The asset ids this volume references.
    pub fn asset_refs(&self) -> impl Iterator<Item = &str> {
        self.grading.lut.iter().flat_map(|lut| lut.as_deref())
    }

    /// Influence 0..=1 at `position` for a volume placed by the column-major
    /// `world` matrix: the shape, the blend distance and the weight.
    pub fn influence(&self, world: &[[f32; 4]; 4], position: [f32; 3]) -> f32 {
        let (outside, scale) = match self.shape {
            VolumeShape::Global => return self.weight.clamp(0.0, 1.0),
            shape => {
                let m = glam::Mat4::from_cols_array_2d(world);
                let det = m.determinant();
                if !m.is_finite() || det.abs() < 1e-12 {
                    return 0.0;
                }
                let local = m.inverse().transform_point3(glam::Vec3::from(position));
                let scale = (m.x_axis.truncate().length()
                    + m.y_axis.truncate().length()
                    + m.z_axis.truncate().length())
                    / 3.0;
                let outside = match shape {
                    VolumeShape::Box { size } => {
                        let half = glam::Vec3::from(size) * 0.5;
                        (local.abs() - half).max(glam::Vec3::ZERO).length()
                    }
                    VolumeShape::Sphere { radius } => (local.length() - radius).max(0.0),
                    VolumeShape::Global => 0.0,
                };
                (outside, scale)
            }
        };
        let distance = outside * scale;
        let factor = if distance <= 0.0 {
            1.0
        } else if self.blend_distance > 0.0 {
            (1.0 - distance / self.blend_distance).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (factor * self.weight).clamp(0.0, 1.0)
    }
}

/// An enabled volume extracted with its world transform.
#[derive(Clone, Debug, PartialEq)]
pub struct VolumeInstance3D {
    /// Entity ID.
    pub id: String,
    /// The volume component.
    pub volume: PostProcessVolume,
    /// World transform of its entity.
    pub world: [[f32; 4]; 4],
}

/// A volume that influenced a view.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ActiveVolume {
    /// Entity ID.
    pub id: String,
    /// Its priority.
    pub priority: i32,
    /// Influence 0..=1 at the camera.
    pub influence: f32,
}

/// The effective settings of one view and the volumes behind them.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedPost {
    /// The effective settings.
    pub settings: PostProcess,
    /// In application order (lowest priority first).
    pub active: Vec<ActiveVolume>,
    /// Whether the camera itself carries a `PostProcess`.
    pub from_camera: bool,
}

/// Evaluate the post-processing of a view at `camera_position`: the camera's
/// own `PostProcess` (or the defaults) is the global base; the enabled
/// `volumes` are applied in ascending priority (ties by ID), each blended by
/// its [`PostProcessVolume::influence`]. `None` when there is neither a
/// camera `PostProcess` nor an influencing volume: the view then keeps the
/// default output.
pub fn resolve_post(
    camera: Option<&PostProcess>,
    volumes: &[VolumeInstance3D],
    camera_position: [f32; 3],
) -> Option<ResolvedPost> {
    let mut settings = camera.cloned().unwrap_or_default();
    let mut ordered: Vec<&VolumeInstance3D> = volumes.iter().filter(|v| v.volume.enabled).collect();
    ordered.sort_by(|a, b| {
        a.volume
            .priority
            .cmp(&b.volume.priority)
            .then_with(|| a.id.cmp(&b.id))
    });
    let mut active = Vec::new();
    for instance in ordered {
        let influence = instance.volume.influence(&instance.world, camera_position);
        if influence <= 0.0 {
            continue;
        }
        instance.volume.apply(&mut settings, influence);
        active.push(ActiveVolume {
            id: instance.id.clone(),
            priority: instance.volume.priority,
            influence,
        });
    }
    (camera.is_some() || !active.is_empty()).then_some(ResolvedPost {
        settings,
        active,
        from_camera: camera.is_some(),
    })
}
