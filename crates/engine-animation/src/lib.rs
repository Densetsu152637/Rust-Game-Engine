//! Validated skeletal clips, CPU pose evaluation, crossfades and skinning.
//!
//! Build [`VectorTrack`] and [`RotationTrack`] channels, group them into one [`Track`]
//! per joint, validate them into a [`Clip`], and play clips with an [`Animator`] or a
//! pose [`graph::GraphPlayer`]. [`Skeleton`] composes local poses into global and skin
//! matrices; [`skin_vertices`] deforms vertices on the CPU. Fallible functions return
//! [`Result`] with this crate's [`Error`].
//!
//! ```
//! use engine_animation::{
//!     Animator, Clip, Interpolation, LocalPose, Playback, Track, Vec3, VectorTrack,
//! };
//! use std::sync::Arc;
//!
//! # fn main() -> engine_animation::Result<()> {
//! let slide = VectorTrack::new(
//!     vec![0., 1.],
//!     vec![Vec3::ZERO, Vec3::X],
//!     Interpolation::Linear,
//! )?;
//! let track = Track {
//!     joint: 0,
//!     translation: Some(slide),
//!     rotation: None,
//!     scale: None,
//! };
//! let clip = Arc::new(Clip::new(1., 1, vec![track], vec![])?);
//! let mut animator = Animator::new(vec![LocalPose::default()])?;
//! animator.play(clip, Playback::default())?;
//! animator.update(0.5)?;
//! assert_eq!(animator.pose()[0].translation, Vec3::new(0.5, 0., 0.));
//! # Ok(())
//! # }
//! ```
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod clip;
mod error;
mod player;
mod skeleton;
use crate::error::ensure;
pub use clip::{Clip, ClipEvent, Interpolation, RotationTrack, Track, VectorTrack};
pub use error::{Error, Result};
pub use glam::{Mat4, Quat, Vec3};
pub use player::{Animator, Playback};
pub use skeleton::{Skeleton, skin_vertices};

/// One joint's local transform relative to its parent.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LocalPose {
    /// Translation relative to the parent joint.
    pub translation: Vec3,
    /// Rotation relative to the parent joint; must be normalized.
    pub rotation: Quat,
    /// Per-axis scale; no component may be near zero.
    pub scale: Vec3,
}
impl Default for LocalPose {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}
impl LocalPose {
    /// Checks that the pose is finite, its rotation normalized and its scale nonsingular.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a component is non-finite, the rotation is not unit length
    /// or a scale component is near zero.
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.translation.is_finite() && self.scale.is_finite() && self.rotation.is_finite(),
            "nonfinite pose"
        );
        ensure!(
            (self.rotation.length_squared() - 1.).abs() < 0.001,
            "rotation must be normalized"
        );
        ensure!(self.scale.abs().min_element() > 1e-6, "singular scale");
        Ok(())
    }
    /// The local scale-rotation-translation matrix.
    #[must_use]
    pub fn matrix(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation, self.translation)
    }
}
/// Blends two equally long poses joint by joint: lerp for translation and scale, slerp for
/// rotation. A `weight` of 0 returns `a`, 1 returns `b`.
///
/// # Errors
///
/// [`Error::Invalid`] when the poses differ in length, `weight` is outside `0..=1`, or an
/// input or blended joint pose fails [`LocalPose::validate`].
pub fn blend_poses(a: &[LocalPose], b: &[LocalPose], weight: f32) -> Result<Vec<LocalPose>> {
    ensure!(
        a.len() == b.len() && weight.is_finite() && (0.0..=1.0).contains(&weight),
        "invalid blend"
    );
    a.iter()
        .zip(b)
        .map(|(a, b)| {
            a.validate()?;
            b.validate()?;
            let pose = LocalPose {
                translation: a.translation.lerp(b.translation, weight),
                rotation: a.rotation.slerp(b.rotation, weight).normalize(),
                scale: a.scale.lerp(b.scale, weight),
            };
            pose.validate()?;
            Ok(pose)
        })
        .collect()
}
pub mod graph;

pub mod ik;

pub mod retarget;
