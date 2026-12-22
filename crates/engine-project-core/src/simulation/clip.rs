//! The `animation` asset document (`ClipDocument`) and its loader.
use super::errors::{invalid, mapped};
use crate::Result;
use engine_animation::{Clip, ClipEvent, Interpolation, RotationTrack, Track, VectorTrack};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Interpolation between keyframes.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sampling {
    /// Hold the previous key.
    Step,
    /// Interpolate between keys.
    #[default]
    Linear,
}
impl From<Sampling> for Interpolation {
    fn from(value: Sampling) -> Self {
        match value {
            Sampling::Step => Self::Step,
            Sampling::Linear => Self::Linear,
        }
    }
}
/// Keyframes of a vector channel.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VectorChannel {
    /// Key times.
    pub times: Vec<f32>,
    /// Key values.
    pub values: Vec<[f32; 3]>,
    /// How to sample between keys.
    #[serde(default)]
    pub interpolation: Sampling,
}
/// Keyframes of a rotation channel.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationChannel {
    /// Key times.
    pub times: Vec<f32>,
    /// Key rotations, `[x, y, z, w]`.
    pub values: Vec<[f32; 4]>,
    /// How to sample between keys.
    #[serde(default)]
    pub interpolation: Sampling,
}
/// The channels of one joint.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipTrack {
    /// Joint index.
    pub joint: usize,
    /// Translation keys.
    #[serde(default)]
    pub translation: Option<VectorChannel>,
    /// Rotation keys.
    #[serde(default)]
    pub rotation: Option<RotationChannel>,
    /// Scale keys.
    #[serde(default)]
    pub scale: Option<VectorChannel>,
}
/// A named marker on the timeline.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    /// Time of the event.
    pub time: f32,
    /// Name of the event.
    pub name: String,
}
/// Versioned clip payload. Joint indices refer to the player's complete node binding list.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipDocument {
    /// Format version; must be 1.
    pub version: u32,
    /// Length of the clip.
    pub duration: f32,
    /// Number of joints.
    pub joints: usize,
    /// Per-joint tracks.
    #[serde(default)]
    pub tracks: Vec<ClipTrack>,
    /// Timeline events.
    #[serde(default)]
    pub events: Vec<Event>,
}
fn vector(v: VectorChannel) -> Result<VectorTrack> {
    VectorTrack::new(
        v.times,
        v.values.into_iter().map(Vec3::from).collect(),
        v.interpolation.into(),
    )
    .map_err(mapped)
}
impl ClipDocument {
    /// Builds the runtime clip.
    ///
    /// # Errors
    /// Returns `simulation.invalid` for an unsupported version or capacity, or when
    /// `engine-animation` rejects a track or the clip.
    pub fn into_clip(self) -> Result<Arc<Clip>> {
        if self.version != 1
            || self.joints > 4096
            || self.tracks.len() > 4096
            || self.events.len() > 4096
        {
            return Err(invalid("Unsupported animation version or capacity"));
        }
        let tracks = self
            .tracks
            .into_iter()
            .map(|t| {
                Ok(Track {
                    joint: t.joint,
                    translation: t.translation.map(vector).transpose()?,
                    rotation: t
                        .rotation
                        .map(|v| {
                            RotationTrack::new(
                                v.times,
                                v.values.into_iter().map(Quat::from_array).collect(),
                                v.interpolation.into(),
                            )
                            .map_err(mapped)
                        })
                        .transpose()?,
                    scale: t.scale.map(vector).transpose()?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        Ok(Arc::new(
            Clip::new(
                self.duration,
                self.joints,
                tracks,
                self.events
                    .into_iter()
                    .map(|e| ClipEvent {
                        time: e.time,
                        name: e.name,
                    })
                    .collect(),
            )
            .map_err(mapped)?,
        ))
    }
}
/// Loads the `animation` asset `id`.
///
/// # Errors
/// Returns the project's asset lookup, path, read and JSON errors, and the errors of
/// [`ClipDocument::into_clip`].
pub fn load_clip(project: &crate::Project, id: &str) -> Result<Arc<Clip>> {
    project.require_asset(id, "animation")?;
    let path = project.resolve_asset(id)?;
    let document: ClipDocument =
        serde_json::from_slice(&crate::schema::read_bounded(&path, 16 * 1024 * 1024)?)?;
    document.into_clip()
}
