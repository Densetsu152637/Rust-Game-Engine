//! Accessibility settings (`engine.AccessibilitySettings`, `docs/accessibility.md`).
//!
//! One authored component and one native resource. The component is data a
//! scene or `component_set` edits; [`AccessibilityControl`] is the resource
//! native code reads and writes, and [`UiScaling`] the scaling it asks for. The
//! per-tick `sync` that copies a changed component into the resource and applies
//! it to the UI is in `engine_project::accessibility`. The colour-vision filter
//! fields are read by the `ui.color_filter` render feature of `engine-ui-render`
//! through the UI GPU queue (`engine_project::ui_tree::UiGpuQueue`).
use crate::{
    Result,
    ui_tree::{UiRoot, UiTextBackend, UiTextKind, UiTextRequest},
};
use bevy_ecs::prelude::{Resource, World};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[doc(hidden)]
pub mod component;

pub use component::{
    ACCESSIBILITY_COMPONENT, AccessibilitySettings, ColorFilterKind, ColorFilterMode,
    ColorFilterSettings, MAX_FOCUS_THICKNESS, MAX_MIN_TEXT_SIZE, MAX_TEXT_SCALE, MAX_UI_SCALE,
    MIN_FOCUS_THICKNESS, MIN_TEXT_SCALE, MIN_UI_SCALE, descriptor, validate_component,
};

impl AccessibilitySettings {
    /// The caption preferences these settings request.
    pub fn caption_settings(&self) -> crate::captions::CaptionSettings {
        crate::captions::CaptionSettings {
            enabled: self.captions_enabled,
            text_scale: self.caption_text_scale,
            background_opacity: self.caption_background_opacity,
            speaker_names: self.caption_speaker_names,
            max_lines: self.caption_max_lines,
            sound_effects: self.caption_sound_effects,
        }
    }

    /// Scaling the UI step applies for these settings.
    pub fn scaling(&self) -> UiScaling {
        UiScaling {
            ui_scale: self.ui_scale,
            text_scale: self.text_scale,
            min_text_size: self.min_text_size,
        }
    }
}

/// State of the platform screen-reader bridge, in the style of
/// `UpscalerStatus`: why it is not available is part of the value.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "state", content = "reason")]
pub enum AccessBridgeStatus {
    /// No bridge exists (headless runs, hosts that did not install one).
    Unavailable(String),
    /// Installed; no assistive technology has connected.
    Idle,
    /// An assistive technology is connected and receives the tree.
    Connected,
}

impl Default for AccessBridgeStatus {
    fn default() -> Self {
        Self::Unavailable("no platform accessibility bridge is installed".into())
    }
}

/// Native accessibility resource: the effective settings and the bridge status.
#[derive(Resource, Clone, Debug, Default)]
pub struct AccessibilityControl {
    /// The settings in effect.
    pub settings: AccessibilitySettings,
    /// Published by the platform bridge (the desktop runner).
    pub bridge: AccessBridgeStatus,
}

impl AccessibilityControl {
    /// Replace the settings after validating them.
    ///
    /// # Errors
    /// The error of the settings validation.
    pub fn set(&mut self, settings: AccessibilitySettings) -> Result<()> {
        settings.validate()?;
        self.settings = settings;
        Ok(())
    }
    /// Sets the UI scale.
    ///
    /// # Errors
    /// The error of [`Self::set`] for a scale that fails validation.
    pub fn set_ui_scale(&mut self, scale: f32) -> Result<()> {
        self.set(AccessibilitySettings {
            ui_scale: scale,
            ..self.settings.clone()
        })
    }
    /// Sets the text scale.
    ///
    /// # Errors
    /// The error of [`Self::set`] for a scale that fails validation.
    pub fn set_text_scale(&mut self, scale: f32) -> Result<()> {
        self.set(AccessibilitySettings {
            text_scale: scale,
            ..self.settings.clone()
        })
    }
    /// Turns reduced motion on or off.
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.settings.reduced_motion = reduced;
    }
    /// Set the colour-vision filter after validating the combination.
    ///
    /// # Errors
    /// The error of the settings validation.
    pub fn set_color_filter(
        &mut self,
        kind: ColorFilterKind,
        mode: ColorFilterMode,
        strength: f32,
    ) -> Result<()> {
        self.set(AccessibilitySettings {
            color_filter: kind,
            color_filter_mode: mode,
            color_filter_strength: strength,
            ..self.settings.clone()
        })
    }
}

/// UI scale, text scale and the text-size floor for one tick or extraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiScaling {
    /// UI scale factor.
    pub ui_scale: f32,
    /// Text scale factor.
    pub text_scale: f32,
    /// Smallest text size.
    pub min_text_size: f32,
}

impl Default for UiScaling {
    fn default() -> Self {
        Self {
            ui_scale: 1.0,
            text_scale: 1.0,
            min_text_size: 0.0,
        }
    }
}

impl UiScaling {
    /// The scaling in force for `world` (identity without the resource). The
    /// settings are a public field and may never have been validated, so the
    /// values are brought into their validated ranges here: a `uiScale` of 0
    /// would otherwise produce an infinite layout viewport.
    pub fn of(world: &World) -> Self {
        world
            .get_resource::<AccessibilityControl>()
            .map(|c| c.settings.scaling().sanitized())
            .unwrap_or_default()
    }

    /// The scalings clamped to the ranges `AccessibilitySettings::validate`
    /// accepts; a non-finite value becomes the identity.
    pub fn sanitized(self) -> Self {
        let clamp = |v: f32, lo: f32, hi: f32, identity: f32| {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                identity
            }
        };
        Self {
            ui_scale: clamp(self.ui_scale, MIN_UI_SCALE, MAX_UI_SCALE, 1.0),
            text_scale: clamp(self.text_scale, MIN_TEXT_SCALE, MAX_TEXT_SCALE, 1.0),
            min_text_size: clamp(self.min_text_size, 0.0, MAX_MIN_TEXT_SIZE, 0.0),
        }
    }

    /// The scaling for a surface the UI scale does not apply to (world
    /// panels): text scale and the text-size floor stay, and the floor is in
    /// that surface's own pixels rather than window pixels divided by the UI scale.
    pub fn unscaled_surface(self) -> Self {
        Self {
            ui_scale: 1.0,
            ..self
        }
    }

    /// Whether nothing is scaled.
    pub fn is_identity(&self) -> bool {
        *self == Self::default()
    }

    /// Size the UI is laid out in: the window size divided by the UI scale,
    /// rounded up so the scaled UI always covers the window.
    pub fn layout_viewport(&self, viewport: [u32; 2]) -> [u32; 2] {
        if self.ui_scale == 1.0 {
            return viewport;
        }
        viewport.map(|v| ((v as f32 / self.ui_scale).ceil() as u32).max(1))
    }

    /// Multiply every node's `fontScale` by the text scale and raise it so
    /// the text is at least `min_text_size` pixels tall on screen. The
    /// authored root is not changed.
    pub fn apply_text(&self, root: &mut UiRoot, text: &dyn UiTextBackend) {
        if self.text_scale == 1.0 && self.min_text_size <= 0.0 {
            return;
        }
        // Line height of each font at fontScale 1, measured once per font.
        let mut unit: BTreeMap<String, f32> = BTreeMap::new();
        for node in &mut root.tree.nodes {
            let mut scale = node.style.font_scale * self.text_scale;
            if self.min_text_size > 0.0 {
                let line = *unit.entry(node.style.font.clone()).or_insert_with(|| {
                    text.measure(&UiTextRequest {
                        text: "Mg",
                        kind: UiTextKind::Plain,
                        font: &node.style.font,
                        scale: 1.0,
                        color: [1.0; 4],
                        max_width: None,
                    })
                    .map(|m| m.line_height)
                    .unwrap_or(0.0)
                });
                if line > 0.0 {
                    scale = scale.max(self.min_text_size / self.ui_scale / line);
                }
            }
            node.style.font_scale = scale.clamp(0.01, 16.0);
        }
    }

    /// [`Self::apply_text`] on a clone, or `None` when nothing would change.
    pub fn text_scaled(&self, root: &UiRoot, text: &dyn UiTextBackend) -> Option<UiRoot> {
        if self.text_scale == 1.0 && self.min_text_size <= 0.0 {
            return None;
        }
        let mut scaled = root.clone();
        self.apply_text(&mut scaled, text);
        Some(scaled)
    }
}
