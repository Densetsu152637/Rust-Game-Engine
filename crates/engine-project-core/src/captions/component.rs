//! The authored `engine.CaptionPlayer` component and the caption preferences of
//! `engine.AccessibilitySettings`.
use super::track::{MAX_CAPTION_TIME, invalid};
use crate::{ComponentDescriptor, Result, accessibility::AccessibilitySettings};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Component name of [`CaptionPlayer`].
pub const CAPTION_PLAYER_COMPONENT: &str = "engine.CaptionPlayer";

/// Authored caption player: plays a `caption_track` asset when the entity
/// exists. The lowest entity carrying it also supplies the presentation style.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct CaptionPlayer {
    /// Format version.
    pub version: u32,
    /// `caption_track` asset ID; empty plays nothing.
    pub track: String,
    /// Start playing when the component appears or changes.
    pub autoplay: bool,
    /// Restart at the end.
    #[serde(rename = "loop")]
    pub looping: bool,
    /// Starting position in seconds.
    pub offset: f64,
    /// Font key of the caption text.
    pub font: String,
    /// Safe-area margin below the captions, in UI pixels.
    pub bottom_margin: f32,
    /// Widest caption, as a fraction of the viewport (`0.2..=1`).
    pub max_width: f32,
}

impl Default for CaptionPlayer {
    fn default() -> Self {
        Self {
            version: 1,
            track: String::new(),
            autoplay: true,
            looping: false,
            offset: 0.0,
            font: String::new(),
            bottom_margin: 48.0,
            max_width: 0.8,
        }
    }
}

impl CaptionPlayer {
    /// Checks the player settings.
    ///
    /// # Errors
    /// Returns an error when a field is invalid.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(invalid("captions.player.invalid", m));
        if self.version != 1 {
            return bad("Unsupported CaptionPlayer version");
        }
        if self.track.len() > 64
            || !self
                .track
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        {
            return bad("track must be a caption_track asset ID of at most 64 characters");
        }
        if !self.offset.is_finite() || !(0.0..=MAX_CAPTION_TIME).contains(&self.offset) {
            return bad("offset must be a finite number of seconds within 0..=1000000");
        }
        if self.font.len() > 128 || self.font.chars().any(char::is_control) {
            return bad("font must be at most 128 characters");
        }
        if !self.bottom_margin.is_finite() || !(0.0..=2000.0).contains(&self.bottom_margin) {
            return bad("bottomMargin must be within 0..=2000");
        }
        if !self.max_width.is_finite() || !(0.2..=1.0).contains(&self.max_width) {
            return bad("maxWidth must be within 0.2..=1");
        }
        Ok(())
    }
}

/// Component descriptor of [`CaptionPlayer`].
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> ComponentDescriptor {
    ComponentDescriptor {
        name: CAPTION_PLAYER_COMPONENT.into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,"properties":{
            "version":{"type":"integer","enum":[1]},
            "track":{"type":"string","maxLength":64},
            "autoplay":{"type":"boolean"},
            "loop":{"type":"boolean"},
            "offset":{"type":"number","minimum":0,"maximum":MAX_CAPTION_TIME},
            "font":{"type":"string","maxLength":128},
            "bottomMargin":{"type":"number","minimum":0,"maximum":2000},
            "maxWidth":{"type":"number","minimum":0.2,"maximum":1}
        }}),
        defaults: serde_json::to_value(CaptionPlayer::default()).expect("defaults serialize"),
        requires: vec![],
        entity_references: vec![],
        data_only: false,
    }
}

/// Typed validation of an authored component value.
///
/// # Errors
/// Returns `captions.player.invalid` when the data does not parse, or the errors of the player
/// validation.
pub fn validate_component(name: &str, data: &serde_json::Value) -> Result<()> {
    if name == CAPTION_PLAYER_COMPONENT {
        serde_json::from_value::<CaptionPlayer>(data.clone())
            .map_err(|e| invalid("captions.player.invalid", e.to_string()))?
            .validate()?;
    }
    Ok(())
}

/// The caption preferences of `engine.AccessibilitySettings`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaptionSettings {
    /// Whether captions are shown.
    pub enabled: bool,
    /// Caption text scale.
    pub text_scale: f32,
    /// Opacity of the caption background.
    pub background_opacity: f32,
    /// Show speaker names.
    pub speaker_names: bool,
    /// Most lines shown at once.
    pub max_lines: u32,
    /// Also caption sound effects.
    pub sound_effects: bool,
}

impl Default for CaptionSettings {
    fn default() -> Self {
        AccessibilitySettings::default().caption_settings()
    }
}
