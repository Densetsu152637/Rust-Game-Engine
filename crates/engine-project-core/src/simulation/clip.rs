//! The `animation` asset document (`ClipDocument`) and its loader.
use super::errors::{invalid, mapped};
use crate::Result;
use engine_animation::{Clip, ClipEvent, Interpolation, RotationTrack, Track, VectorTrack};
use glam::{Quat, Vec3};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sampling {
    Step,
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
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VectorChannel {
    pub times: Vec<f32>,
    pub values: Vec<[f32; 3]>,
    #[serde(default)]
    pub interpolation: Sampling,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RotationChannel {
    pub times: Vec<f32>,
    pub values: Vec<[f32; 4]>,
    #[serde(default)]
    pub interpolation: Sampling,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipTrack {
    pub joint: usize,
    #[serde(default)]
    pub translation: Option<VectorChannel>,
    #[serde(default)]
    pub rotation: Option<RotationChannel>,
    #[serde(default)]
    pub scale: Option<VectorChannel>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub time: f32,
    pub name: String,
}
/// Versioned clip payload. Joint indices refer to the player's complete node binding list.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClipDocument {
    pub version: u32,
    pub duration: f32,
    pub joints: usize,
    #[serde(default)]
    pub tracks: Vec<ClipTrack>,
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
pub fn load_clip(project: &crate::Project, id: &str) -> Result<Arc<Clip>> {
    project.require_asset(id, "animation")?;
    let path = project.resolve_asset(id)?;
    let document: ClipDocument =
        serde_json::from_slice(&crate::schema::read_bounded(&path, 16 * 1024 * 1024)?)?;
    document.into_clip()
}
