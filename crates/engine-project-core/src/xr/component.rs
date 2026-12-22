//! The authored `engine.XrSettings` component.
use crate::{ComponentDescriptor, Error, Result};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Component name of [`XrSettings`].
pub const XR_SETTINGS_COMPONENT: &str = "engine.XrSettings";

/// Tracking-space origin used for poses and the projection layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XrReferenceSpace {
    /// Floor-level origin at the centre of the guardian/chaperone bounds.
    #[default]
    Stage,
    /// Origin at the headset's position when the session started (seated).
    Local,
}

/// Which eye the desktop window mirrors.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XrMirrorMode {
    /// No mirror.
    None,
    /// Mirror the left eye.
    #[default]
    LeftEye,
    /// Mirror the right eye.
    RightEye,
}

/// Defaults applied to haptic requests that leave a field unset.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct XrHapticDefaults {
    /// When false, haptic requests are discarded.
    pub enabled: bool,
    /// Vibration amplitude in `[0,1]`.
    pub amplitude: f32,
    /// Pulse length in milliseconds; 0 asks the runtime for its shortest pulse.
    pub duration_ms: f32,
    /// Vibration frequency in Hz; 0 lets the runtime choose.
    pub frequency_hz: f32,
}
impl Default for XrHapticDefaults {
    fn default() -> Self {
        Self {
            enabled: true,
            amplitude: 0.5,
            duration_ms: 50.0,
            frequency_hz: 0.0,
        }
    }
}

/// Authored XR configuration (`engine.XrSettings`, version 1).
#[derive(Component, Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct XrSettings {
    /// Request an XR session when an XR host runs this project.
    pub enabled: bool,
    /// Tracking reference space.
    pub reference_space: XrReferenceSpace,
    /// Multiplier on the runtime's recommended per-eye resolution, in [0.25, 2].
    pub render_scale: f32,
    /// What the desktop window shows.
    pub mirror: XrMirrorMode,
    /// Near clip distance in metres, in [0.001, 10].
    pub near_clip: f32,
    /// Far clip distance in metres, in [0.01, 100000]; must exceed `near_clip`.
    pub far_clip: f32,
    /// Deadzone of triggers and grips, in [0, 0.95].
    pub trigger_deadzone: f32,
    /// Deadzone of thumbsticks and trackpads, in [0, 0.95].
    pub thumbstick_deadzone: f32,
    /// Default haptic pulse.
    pub haptics: XrHapticDefaults,
}
impl Default for XrSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            reference_space: XrReferenceSpace::Stage,
            render_scale: 1.0,
            mirror: XrMirrorMode::LeftEye,
            near_clip: 0.05,
            far_clip: 1000.0,
            trigger_deadzone: crate::input::XR_TRIGGER_DEADZONE,
            thumbstick_deadzone: crate::input::XR_THUMBSTICK_DEADZONE,
            haptics: XrHapticDefaults::default(),
        }
    }
}
/// An XR settings error.
#[doc(hidden)]
pub fn invalid(message: impl Into<String>) -> Error {
    Error::new("xr.settings.invalid", message)
}
/// Whether `value` is finite and within `min..=max`.
#[doc(hidden)]
pub fn within(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}
impl XrSettings {
    /// Range and cross-field checks; the component schema checks the same
    /// ranges, so authored data and native construction agree.
    ///
    /// # Errors
    /// Returns `xr.settings.invalid` when a setting is out of range.
    pub fn validate(&self) -> Result<()> {
        let checks = [
            (
                within(self.render_scale, 0.25, 2.0),
                "render_scale must be in [0.25, 2]",
            ),
            (
                within(self.near_clip, 0.001, 10.0),
                "near_clip must be in [0.001, 10]",
            ),
            (
                within(self.far_clip, 0.01, 100_000.0),
                "far_clip must be in [0.01, 100000]",
            ),
            (
                self.far_clip > self.near_clip,
                "far_clip must exceed near_clip",
            ),
            (
                within(self.trigger_deadzone, 0.0, 0.95),
                "trigger_deadzone must be in [0, 0.95]",
            ),
            (
                within(self.thumbstick_deadzone, 0.0, 0.95),
                "thumbstick_deadzone must be in [0, 0.95]",
            ),
            (
                within(self.haptics.amplitude, 0.0, 1.0),
                "haptics.amplitude must be in [0, 1]",
            ),
            (
                within(self.haptics.duration_ms, 0.0, 10_000.0),
                "haptics.duration_ms must be in [0, 10000]",
            ),
            (
                within(self.haptics.frequency_hz, 0.0, 1000.0),
                "haptics.frequency_hz must be in [0, 1000]",
            ),
        ];
        match checks.into_iter().find(|(ok, _)| !ok) {
            Some((_, message)) => Err(invalid(message)),
            None => Ok(()),
        }
    }
}

fn number(min: f64, max: f64, description: &str) -> serde_json::Value {
    json!({"type":"number","minimum":min,"maximum":max,"description":description})
}
/// Built-in catalog descriptor of [`XrSettings`].
///
/// # Panics
/// Only if a built-in default value failed to serialize, a programming error.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub fn descriptor() -> ComponentDescriptor {
    let haptics = json!({"type":"object","additionalProperties":false,
    "description":"Defaults for haptic requests that leave a field unset",
    "properties":{
        "enabled":{"type":"boolean","description":"Discard haptic requests when false"},
        "amplitude":number(0.0, 1.0, "Vibration amplitude"),
        "duration_ms":number(0.0, 10000.0, "Pulse length in milliseconds; 0 = runtime minimum"),
        "frequency_hz":number(0.0, 1000.0, "Vibration frequency in Hz; 0 = runtime default"),
    }});
    ComponentDescriptor {
        name: XR_SETTINGS_COMPONENT.into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,
        "description":"PC VR (OpenXR) settings; the entity Transform is the tracking-space origin",
        "properties":{
            "enabled":{"type":"boolean","description":"Request an XR session when an XR host runs the project"},
            "reference_space":{"type":"string","enum":["stage","local"],"description":"stage = floor-level play-area origin; local = seated origin at session start"},
            "render_scale":number(0.25, 2.0, "Multiplier on the runtime's recommended per-eye resolution"),
            "mirror":{"type":"string","enum":["none","left_eye","right_eye"],"description":"Eye mirrored to the desktop window"},
            "near_clip":number(0.001, 10.0, "Near clip distance in metres"),
            "far_clip":number(0.01, 100000.0, "Far clip distance in metres; must exceed near_clip"),
            "trigger_deadzone":number(0.0, 0.95, "Deadzone of triggers and grips"),
            "thumbstick_deadzone":number(0.0, 0.95, "Deadzone of thumbsticks and trackpads"),
            "haptics":haptics,
        }}),
        defaults: serde_json::to_value(XrSettings::default()).expect("finite builtin defaults"),
        requires: vec!["Transform".into()],
        entity_references: vec![],
        data_only: false,
    }
}
