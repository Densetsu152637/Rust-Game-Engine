//! The authored `engine.SequencePlayer` component.
use crate::{ComponentDescriptor, Error, Result};
use bevy_ecs::prelude::Component;
use engine_sequencer::{Player, Timeline};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

/// Component name of [`SequencePlayer`].
pub const SEQUENCE_PLAYER_COMPONENT: &str = "engine.SequencePlayer";

/// `engine.SequencePlayer`: plays a timeline.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SequencePlayer {
    /// The timeline to play.
    pub timeline: Timeline,
    /// Empty binds index zero to the owner. Nonempty lists use authored entity IDs.
    pub bindings: Vec<String>,
    /// Start playing on spawn.
    pub autoplay: bool,
    /// Restart at the end.
    pub looping: bool,
    /// Playback speed.
    pub speed: f64,
}
impl Default for SequencePlayer {
    fn default() -> Self {
        Self {
            timeline: Timeline::default(),
            bindings: vec![],
            autoplay: true,
            looping: false,
            speed: 1.,
        }
    }
}
impl SequencePlayer {
    /// Checks the bindings, timeline and speed.
    ///
    /// # Errors
    /// Returns `sequence.invalid` when one of them is rejected.
    pub fn validate(&self) -> Result<()> {
        let mut unique = BTreeSet::new();
        if self.bindings.len() > engine_sequencer::MAX_BINDINGS
            || self.bindings.iter().any(|id| {
                id.is_empty()
                    || id.len() > 128
                    || id.chars().any(char::is_control)
                    || !unique.insert(id)
            })
        {
            return Err(invalid("Sequence bindings must be unique entity IDs"));
        }
        let compiled = self
            .timeline
            .compile(self.bindings.len().max(1))
            .map_err(mapped)?;
        let mut player = Player::new(std::sync::Arc::new(compiled));
        player.set_speed(self.speed).map_err(mapped)
    }
}

/// Component descriptor of [`SequencePlayer`].
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> ComponentDescriptor {
    ComponentDescriptor {
        name: SEQUENCE_PLAYER_COMPONENT.into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,"properties":{
            "timeline":{"type":"object"},
            "bindings":{"type":"array","maxItems":128,"items":{"type":"string","minLength":1,"maxLength":128}},
            "autoplay":{"type":"boolean"},"looping":{"type":"boolean"},
            "speed":{"type":"number","minimum":-100,"maximum":100}
        }}),
        defaults: serde_json::to_value(SequencePlayer::default())
            .expect("sequence defaults serialize"),
        requires: vec![],
        entity_references: vec![],
        data_only: false,
    }
}
/// Typed validation for the components of this module; other names pass.
///
/// # Errors
/// Returns `sequence.invalid` or the parse error when the data is invalid.
pub fn validate_component(name: &str, data: &serde_json::Value) -> Result<()> {
    if name == SEQUENCE_PLAYER_COMPONENT {
        serde_json::from_value::<SequencePlayer>(data.clone())?.validate()?;
    }
    Ok(())
}

/// A sequencer error.
#[doc(hidden)]
pub fn invalid(message: impl Into<String>) -> Error {
    Error::new("sequence.invalid", message)
}
/// A sequencer error from another error's message.
#[doc(hidden)]
pub fn mapped(error: impl std::fmt::Display) -> Error {
    invalid(error.to_string())
}
