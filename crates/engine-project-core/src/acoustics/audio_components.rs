//! Authored audio components (`engine.AudioEmitter`, `engine.AudioListener`).
//!
//! Same conventions as [`super::components`]: `#[serde(default,
//! deny_unknown_fields)]`, no nulls, and typed `validate()` methods.
use super::components::{EMITTER, finite_in, identifier, invalid};
use crate::Result;
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};

/// Mixer bus of an emitter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmitterBus {
    /// The music bus.
    Music,
    /// The effects bus.
    #[default]
    Effects,
    /// The dialogue bus.
    Dialogue,
}
impl From<EmitterBus> for engine_audio::Bus {
    fn from(value: EmitterBus) -> Self {
        match value {
            EmitterBus::Music => Self::Music,
            EmitterBus::Effects => Self::Effects,
            EmitterBus::Dialogue => Self::Dialogue,
        }
    }
}
/// How loudness falls off with distance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EmitterAttenuation {
    /// No attenuation.
    None,
    /// Linear falloff.
    Linear,
    /// Inverse-distance falloff.
    #[default]
    Inverse,
}
impl From<EmitterAttenuation> for engine_audio::Attenuation {
    fn from(value: EmitterAttenuation) -> Self {
        match value {
            EmitterAttenuation::None => Self::None,
            EmitterAttenuation::Linear => Self::Linear,
            EmitterAttenuation::Inverse => Self::Inverse,
        }
    }
}
/// Distance model of a spatial emitter (the fields of `engine_audio::SpatialOptions`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EmitterSpatial {
    /// Distance at which attenuation starts.
    pub min_distance: f32,
    /// Distance at which attenuation ends.
    pub max_distance: f32,
    /// Rolloff factor.
    pub rolloff: f32,
    /// Falloff curve.
    pub attenuation: EmitterAttenuation,
}
impl Default for EmitterSpatial {
    fn default() -> Self {
        Self {
            min_distance: 1.0,
            max_distance: 100.0,
            rolloff: 1.0,
            attenuation: EmitterAttenuation::Inverse,
        }
    }
}

/// `engine.AudioEmitter`: resident/streamed catalog audio or a procedural graph.
/// Spatial voices follow the entity and use the common acoustic ownership path.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioEmitter {
    /// Asset ID of kind `audio`.
    pub clip: String,
    /// File-backed streaming instead of resident PCM.
    pub streamed: bool,
    /// Procedural audio graph played instead of the clip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub graph: Option<String>,
    /// Initial graph parameters.
    pub parameters: std::collections::BTreeMap<String, f32>,
    /// Stream queue length in frames.
    pub queue_frames: usize,
    /// Length of graph playback in frames.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_frames: Option<u64>,
    /// Start playing when the scene starts.
    pub autoplay: bool,
    /// Whether playback loops.
    pub looped: bool,
    /// Mixer bus.
    pub bus: EmitterBus,
    /// Volume multiplier.
    pub gain: f32,
    /// Pitch multiplier.
    pub pitch: f32,
    /// Spatial playback settings; `None` is non-spatial.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spatial: Option<EmitterSpatial>,
    /// Event name that restarts playback, delivered through `audio::notify`
    /// (including `trigger:<entity>:<enter|stay|exit>` from 2D triggers).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_on: Option<String>,
    /// Event name that stops playback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stop_on: Option<String>,
}
impl Default for AudioEmitter {
    fn default() -> Self {
        Self {
            clip: String::new(),
            streamed: false,
            graph: None,
            parameters: std::collections::BTreeMap::new(),
            queue_frames: 4096,
            duration_frames: None,
            autoplay: true,
            looped: false,
            bus: EmitterBus::Effects,
            gain: 1.0,
            pitch: 1.0,
            spatial: Some(EmitterSpatial::default()),
            play_on: None,
            stop_on: None,
        }
    }
}
impl AudioEmitter {
    /// Checks the source and playback settings.
    ///
    /// # Errors
    /// Returns `acoustics.component.invalid` when a field is invalid.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(invalid("audio.emitter.invalid", format!("{EMITTER}: {m}")));
        // Empty defaults are structurally valid catalog placeholders; runtime requires a source.
        if !self.clip.is_empty() && !identifier(&self.clip) {
            return bad("clip must name an audio asset");
        }
        if self.graph.as_ref().is_some_and(|id| !identifier(id)) {
            return bad("graph must name a graph asset");
        }
        if self.graph.is_some() && (!self.clip.is_empty() || self.streamed) {
            return bad("Select exactly one clip or graph; streamed selects a file only");
        }
        if self.graph.is_none() && (!self.parameters.is_empty() || self.duration_frames.is_some()) {
            return bad("Parameters and duration require a procedural graph");
        }
        if self.looped && (self.streamed || self.graph.is_some()) {
            return bad("Looped nonresident sources are not supported");
        }
        if !(2..=65536).contains(&self.queue_frames)
            || self.duration_frames.is_some_and(|n| n > 192000_u64 * 86400)
        {
            return bad("Invalid queue size or duration");
        }
        if self.parameters.len() > 64
            || self.parameters.iter().any(|(name, value)| {
                name.is_empty()
                    || name.len() > 64
                    || name.chars().any(char::is_control)
                    || !value.is_finite()
                    || value.abs() > 1e6
            })
        {
            return bad("At most 64 bounded finite graph parameters");
        }
        if !finite_in(self.gain, 0.0, 1.0) || !finite_in(self.pitch, 0.125, 8.0) {
            return bad("gain 0-1 and pitch 0.125-8");
        }
        if let Some(s) = &self.spatial
            && (!finite_in(s.min_distance, 0.0001, 1e6)
                || !finite_in(s.max_distance, 0.0001, 1e6)
                || s.max_distance <= s.min_distance
                || !finite_in(s.rolloff, 0.0, 100.0))
        {
            return bad("spatial needs 0 < min_distance < max_distance and rolloff 0-100");
        }
        for event in [&self.play_on, &self.stop_on].into_iter().flatten() {
            if event.is_empty() || event.len() > 128 || event.chars().any(char::is_control) {
                return bad("play_on and stop_on are event names of 1-128 characters");
            }
        }
        Ok(())
    }
    /// Mixer play options for this emitter (acoustics are merged separately).
    pub fn play_options(&self, owner: &str) -> engine_audio::PlayOptions {
        let mut options = engine_audio::PlayOptions {
            looped: self.looped,
            bus: self.bus.into(),
            gain: self.gain,
            owner: owner.into(),
            pitch: self.pitch,
            ..Default::default()
        };
        if let Some(s) = &self.spatial {
            options.spatial.enabled = true;
            options.spatial.min_distance = s.min_distance;
            options.spatial.max_distance = s.max_distance;
            options.spatial.rolloff = s.rolloff;
            options.spatial.attenuation = s.attenuation.into();
        }
        options
    }
}

/// `engine.AudioListener`: the entity's world pose is the listener. When several
/// are active the first in authored-ID order wins; a native
/// `audio::listener` call overrides it.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioListener {
    /// Whether this listener is the one in use.
    pub active: bool,
}
impl Default for AudioListener {
    fn default() -> Self {
        Self { active: true }
    }
}
