//! The authored `engine.AccessibilitySettings` component.
use crate::{ComponentDescriptor, Error, Result, captions::track::MAX_CAPTION_LINES};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Component name of [`AccessibilitySettings`].
pub const ACCESSIBILITY_COMPONENT: &str = "engine.AccessibilitySettings";
/// Smallest UI scale.
pub const MIN_UI_SCALE: f32 = 0.5;
/// Largest UI scale.
pub const MAX_UI_SCALE: f32 = 4.0;
/// Smallest text scale.
pub const MIN_TEXT_SCALE: f32 = 0.5;
/// Largest text scale.
pub const MAX_TEXT_SCALE: f32 = 4.0;
/// Largest `minTextSize` in logical pixels.
pub const MAX_MIN_TEXT_SIZE: f32 = 96.0;
/// Thinnest focus indicator.
pub const MIN_FOCUS_THICKNESS: f32 = 1.0;
/// Thickest focus indicator.
pub const MAX_FOCUS_THICKNESS: f32 = 16.0;

fn invalid(message: impl Into<String>) -> Error {
    Error::new("accessibility.invalid", message)
}

/// Which colour-vision deficiency the screen filter simulates or compensates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorFilterKind {
    /// No filter.
    #[default]
    None,
    /// Missing L (long-wavelength, red) cones.
    Protanopia,
    /// Missing M (medium-wavelength, green) cones.
    Deuteranopia,
    /// Missing S (short-wavelength, blue) cones.
    Tritanopia,
    /// No cone response: greyscale (Rec. 709 luminance).
    Achromatopsia,
}

impl ColorFilterKind {
    /// Every filter kind.
    pub const ALL: [Self; 5] = [
        Self::None,
        Self::Protanopia,
        Self::Deuteranopia,
        Self::Tritanopia,
        Self::Achromatopsia,
    ];

    /// Stable name used in authored data and status.
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Protanopia => "protanopia",
            Self::Deuteranopia => "deuteranopia",
            Self::Tritanopia => "tritanopia",
            Self::Achromatopsia => "achromatopsia",
        }
    }
}

/// What the colour-vision filter does with the deficiency it names.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorFilterMode {
    /// Show the scene as a person with the deficiency sees it (a design and
    /// testing aid).
    #[default]
    Simulate,
    /// Daltonize: shift the colour information the deficiency loses into
    /// channels that remain distinguishable (for players with the deficiency).
    Correct,
}

impl ColorFilterMode {
    /// The serialized name of the mode.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Simulate => "simulate",
            Self::Correct => "correct",
        }
    }
}

/// The colour-vision filter fields of [`AccessibilitySettings`] as one value.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorFilterSettings {
    /// Which color-vision filter.
    pub kind: ColorFilterKind,
    /// How the filter is applied.
    pub mode: ColorFilterMode,
    /// Blend from the unfiltered scene (0) to the full effect (1).
    pub strength: f32,
}

impl Default for ColorFilterSettings {
    fn default() -> Self {
        Self {
            kind: ColorFilterKind::None,
            mode: ColorFilterMode::Simulate,
            strength: 1.0,
        }
    }
}

impl ColorFilterSettings {
    /// Whether the filter changes any pixel.
    pub fn is_active(&self) -> bool {
        self.kind != ColorFilterKind::None && self.strength > 0.0
    }
}

/// User accessibility preferences. Attach as `engine.AccessibilitySettings`
/// to any entity; the lowest entity carrying it wins.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct AccessibilitySettings {
    /// Format version.
    pub version: u32,
    /// Multiplier of the UI's logical pixels: layout, hit testing and drawing
    /// all scale together (`0.5..=4`).
    pub ui_scale: f32,
    /// Multiplier of every node's `fontScale` (`0.5..=4`).
    pub text_scale: f32,
    /// Smallest on-screen line height, in window logical pixels (after UI
    /// scale), that text may have; `0` disables the floor.
    pub min_text_size: f32,
    /// Transitions become instant and non-essential animations stop.
    pub reduced_motion: bool,
    /// A screen reader is in use: build the accessibility tree every tick.
    /// The platform bridge also turns the tree on when one connects.
    pub screen_reader: bool,
    /// Thickness of the keyboard focus ring in logical pixels (`1..=16`).
    pub focus_thickness: f32,
    /// Draw the focus ring as a light ring inside a dark one, visible on any
    /// background.
    pub focus_high_contrast: bool,
    /// Name of a `UiTheme` made the active theme while set (roots that name
    /// their own theme keep it). Clearing it restores the previous theme.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_contrast_theme: Option<String>,
    /// Colour-vision filter applied to the 3D scene (see `docs/accessibility.md`);
    /// `none` disables it.
    pub color_filter: ColorFilterKind,
    /// Simulate the deficiency or correct for it (`achromatopsia` has no correction).
    pub color_filter_mode: ColorFilterMode,
    /// Blend between the unfiltered scene (0) and the full filter (1).
    pub color_filter_strength: f32,
    /// Show captions (`docs/accessibility.md#captions-and-subtitles`).
    pub captions_enabled: bool,
    /// Multiplier of the caption text size, on top of `textScale` (`0.5..=4`).
    pub caption_text_scale: f32,
    /// Opacity of the box behind each caption (`0..=1`).
    pub caption_background_opacity: f32,
    /// Prefix dialogue with the speaker's name.
    pub caption_speaker_names: bool,
    /// Most captions shown at once (`1..=8`).
    pub caption_max_lines: u32,
    /// Show captions for sounds and music (bracketed descriptions).
    pub caption_sound_effects: bool,
}

impl Default for AccessibilitySettings {
    fn default() -> Self {
        Self {
            version: 1,
            ui_scale: 1.0,
            text_scale: 1.0,
            min_text_size: 0.0,
            reduced_motion: false,
            screen_reader: false,
            focus_thickness: 2.0,
            focus_high_contrast: false,
            high_contrast_theme: None,
            color_filter: ColorFilterKind::None,
            color_filter_mode: ColorFilterMode::Simulate,
            color_filter_strength: 1.0,
            captions_enabled: true,
            caption_text_scale: 1.0,
            caption_background_opacity: 0.6,
            caption_speaker_names: true,
            caption_max_lines: 3,
            caption_sound_effects: true,
        }
    }
}

impl AccessibilitySettings {
    /// Checks that every setting is in range.
    ///
    /// # Errors
    /// Returns `accessibility.invalid` when a setting is out of range.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(invalid("Unsupported AccessibilitySettings version"));
        }
        let within = |v: f32, lo: f32, hi: f32| v.is_finite() && (lo..=hi).contains(&v);
        if !within(self.ui_scale, MIN_UI_SCALE, MAX_UI_SCALE) {
            return Err(invalid("uiScale must be within 0.5..=4"));
        }
        if !within(self.text_scale, MIN_TEXT_SCALE, MAX_TEXT_SCALE) {
            return Err(invalid("textScale must be within 0.5..=4"));
        }
        if !within(self.min_text_size, 0.0, MAX_MIN_TEXT_SIZE) {
            return Err(invalid("minTextSize must be within 0..=96"));
        }
        if !within(
            self.focus_thickness,
            MIN_FOCUS_THICKNESS,
            MAX_FOCUS_THICKNESS,
        ) {
            return Err(invalid("focusThickness must be within 1..=16"));
        }
        if let Some(name) = &self.high_contrast_theme
            && !((1..=64).contains(&name.len())
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
        {
            return Err(invalid("highContrastTheme is not a valid theme name"));
        }
        if !within(self.color_filter_strength, 0.0, 1.0) {
            return Err(invalid("colorFilterStrength must be within 0..=1"));
        }
        if !within(self.caption_text_scale, MIN_TEXT_SCALE, MAX_TEXT_SCALE) {
            return Err(invalid("captionTextScale must be within 0.5..=4"));
        }
        if !within(self.caption_background_opacity, 0.0, 1.0) {
            return Err(invalid("captionBackgroundOpacity must be within 0..=1"));
        }
        if !(1..=MAX_CAPTION_LINES).contains(&self.caption_max_lines) {
            return Err(invalid("captionMaxLines must be within 1..=8"));
        }
        if self.color_filter == ColorFilterKind::Achromatopsia
            && self.color_filter_mode == ColorFilterMode::Correct
        {
            return Err(invalid(
                "colorFilterMode correct has no correction for achromatopsia; use simulate",
            ));
        }
        Ok(())
    }

    /// The colour-vision filter these settings request.
    pub fn color_filter_settings(&self) -> ColorFilterSettings {
        ColorFilterSettings {
            kind: self.color_filter,
            mode: self.color_filter_mode,
            strength: self.color_filter_strength,
        }
    }
}

/// Typed validation of an authored component value.
///
/// # Errors
/// The parse error of the data, or the errors of [`AccessibilitySettings::validate`].
pub fn validate_component(name: &str, data: &serde_json::Value) -> Result<()> {
    if name == ACCESSIBILITY_COMPONENT {
        serde_json::from_value::<AccessibilitySettings>(data.clone())?.validate()?;
    }
    Ok(())
}

/// Component descriptor of [`AccessibilitySettings`].
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> ComponentDescriptor {
    ComponentDescriptor {
        name: ACCESSIBILITY_COMPONENT.into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,"properties":{
            "version":{"type":"integer","enum":[1]},
            "uiScale":{"type":"number","minimum":MIN_UI_SCALE,"maximum":MAX_UI_SCALE},
            "textScale":{"type":"number","minimum":MIN_TEXT_SCALE,"maximum":MAX_TEXT_SCALE},
            "minTextSize":{"type":"number","minimum":0,"maximum":MAX_MIN_TEXT_SIZE},
            "reducedMotion":{"type":"boolean"},
            "screenReader":{"type":"boolean"},
            "focusThickness":{"type":"number","minimum":MIN_FOCUS_THICKNESS,"maximum":MAX_FOCUS_THICKNESS},
            "focusHighContrast":{"type":"boolean"},
            "highContrastTheme":{"type":"string","minLength":1,"maxLength":64},
            "colorFilter":{"type":"string","enum":["none","protanopia","deuteranopia","tritanopia","achromatopsia"]},
            "colorFilterMode":{"type":"string","enum":["simulate","correct"]},
            "colorFilterStrength":{"type":"number","minimum":0,"maximum":1},
            "captionsEnabled":{"type":"boolean"},
            "captionTextScale":{"type":"number","minimum":MIN_TEXT_SCALE,"maximum":MAX_TEXT_SCALE},
            "captionBackgroundOpacity":{"type":"number","minimum":0,"maximum":1},
            "captionSpeakerNames":{"type":"boolean"},
            "captionMaxLines":{"type":"integer","minimum":1,"maximum":MAX_CAPTION_LINES},
            "captionSoundEffects":{"type":"boolean"}
        }}),
        defaults: serde_json::to_value(AccessibilitySettings::default())
            .expect("defaults serialize"),
        requires: vec![],
        entity_references: vec![],
        data_only: false,
    }
}
