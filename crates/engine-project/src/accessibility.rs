//! Accessibility settings (`engine.AccessibilitySettings`, `docs/accessibility.md`).
//!
//! One authored component and one native resource. The component is data a
//! scene or `component_set` edits; [`AccessibilityControl`] is the resource
//! native code reads and writes. Every UI tick [`sync`] copies a changed
//! component into the resource and applies the resource: reduced motion and
//! the high-contrast theme reach [`UiStyleSettings`], the screen-reader hint
//! reaches `GameUi`, and [`UiScaling`] scales layout, hit testing and text. The
//! colour-vision filter fields are read by the `ui.color_filter` render feature
//! of `engine-ui-render` through the UI GPU queue ([`crate::ui_tree::UiGpuQueue`]).
use crate::{
    Result,
    ui_tree::{GameUi, UiRoot, UiStyleSettings, UiTextBackend, UiTextKind, UiTextRequest},
};
use bevy_ecs::prelude::{Entity, Resource, World};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub(crate) mod component;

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
    pub settings: AccessibilitySettings,
    /// Published by the platform bridge (the desktop runner).
    pub bridge: AccessBridgeStatus,
}

impl AccessibilityControl {
    /// Replace the settings after validating them.
    pub fn set(&mut self, settings: AccessibilitySettings) -> Result<()> {
        settings.validate()?;
        self.settings = settings;
        Ok(())
    }
    pub fn set_ui_scale(&mut self, scale: f32) -> Result<()> {
        self.set(AccessibilitySettings {
            ui_scale: scale,
            ..self.settings.clone()
        })
    }
    pub fn set_text_scale(&mut self, scale: f32) -> Result<()> {
        self.set(AccessibilitySettings {
            text_scale: scale,
            ..self.settings.clone()
        })
    }
    pub fn set_reduced_motion(&mut self, reduced: bool) {
        self.settings.reduced_motion = reduced;
    }
    /// Set the colour-vision filter after validating the combination.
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

/// Bookkeeping of what [`sync`] last applied. Starts from the default
/// settings, so default settings never override values native code set
/// directly on `UiStyleSettings`.
#[derive(Resource)]
pub struct AccessibilityRuntime {
    last_component: Option<AccessibilitySettings>,
    applied: Option<AccessibilitySettings>,
    /// Active theme before the high-contrast theme replaced it.
    saved_theme: Option<Option<String>>,
}

impl Default for AccessibilityRuntime {
    fn default() -> Self {
        Self {
            last_component: None,
            applied: Some(AccessibilitySettings::default()),
            saved_theme: None,
        }
    }
}

pub fn register(app: &mut engine_core::EngineApp) -> Result<()> {
    crate::register_component::<AccessibilitySettings>(app, ACCESSIBILITY_COMPONENT, 1)?;
    let world = app.world_mut();
    world.insert_resource(AccessibilityControl::default());
    world.insert_resource(AccessibilityRuntime::default());
    crate::remap_ui::register(app)?;
    Ok(())
}

/// Copy a changed component into the resource and apply the resource to the
/// style settings and the UI. Called at the start of every UI tick; returns
/// the scaling to use for it.
pub(crate) fn sync(world: &mut World) -> UiScaling {
    if !world.contains_resource::<AccessibilityControl>() {
        return UiScaling::default();
    }
    let component: Option<AccessibilitySettings> =
        crate::walk::with::<AccessibilitySettings>(world)
            .filter_map(|e| e.get::<AccessibilitySettings>().map(|s| (e.id(), s)))
            .min_by_key(|(id, _): &(Entity, _)| id.to_bits())
            .map(|(_, s)| s.clone());
    let mut runtime = world
        .remove_resource::<AccessibilityRuntime>()
        .unwrap_or_default();
    let mut control = world.resource_mut::<AccessibilityControl>();
    if component != runtime.last_component {
        if let Some(settings) = &component
            && settings.validate().is_ok()
        {
            control.settings = settings.clone();
        }
        runtime.last_component = component;
    }
    if control.settings.validate().is_err() {
        // Native code wrote an invalid value directly: keep the last applied one.
        if let Some(applied) = &runtime.applied {
            control.settings = applied.clone();
        } else {
            control.settings = AccessibilitySettings::default();
        }
    }
    let settings = control.settings.clone();
    let platform = control.bridge == AccessBridgeStatus::Connected;
    if runtime.applied.as_ref() != Some(&settings) {
        if let Some(mut style) = world.get_resource_mut::<UiStyleSettings>() {
            let before = runtime.applied.as_ref();
            if before.is_none_or(|b| b.reduced_motion != settings.reduced_motion) {
                style.set_reduced_motion(settings.reduced_motion);
            }
            let wanted = settings.high_contrast_theme.as_deref();
            let had = before.and_then(|b| b.high_contrast_theme.as_deref());
            if wanted != had {
                match wanted {
                    Some(name) => {
                        if runtime.saved_theme.is_none() {
                            runtime.saved_theme = Some(style.active_theme().map(str::to_owned));
                        }
                        style.set_active_theme(name);
                    }
                    None => match runtime.saved_theme.take() {
                        Some(Some(previous)) => style.set_active_theme(previous),
                        Some(None) => style.clear_active_theme(),
                        None => {}
                    },
                }
            }
        }
        runtime.applied = Some(settings.clone());
    }
    if let Some(mut ui) = world.get_resource_mut::<GameUi>() {
        ui.set_accessibility_hint(settings.screen_reader || platform);
    }
    world.insert_resource(runtime);
    settings.scaling()
}

/// UI scale, text scale and the text-size floor for one tick or extraction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UiScaling {
    pub ui_scale: f32,
    pub text_scale: f32,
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
