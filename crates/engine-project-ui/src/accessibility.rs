//! Accessibility settings (`engine.AccessibilitySettings`, `docs/accessibility.md`).
//!
//! The component, the [`AccessibilityControl`] resource and [`UiScaling`] are in
//! `engine_project_core::accessibility`; this module drives them. Every UI tick [`sync`]
//! copies a changed component into the resource and applies the resource: reduced motion
//! and the high-contrast theme reach [`UiStyleSettings`], the screen-reader hint reaches
//! `GameUi`, and [`UiScaling`] scales layout, hit testing and text.
use crate::{
    Result,
    ui_tree::{GameUi, UiStyleSettings},
};
use bevy_ecs::prelude::{Entity, Resource, World};

pub use engine_project_core::accessibility::{
    ACCESSIBILITY_COMPONENT, AccessBridgeStatus, AccessibilityControl, AccessibilitySettings,
    ColorFilterKind, ColorFilterMode, ColorFilterSettings, MAX_FOCUS_THICKNESS, MAX_MIN_TEXT_SIZE,
    MAX_TEXT_SCALE, MAX_UI_SCALE, MIN_FOCUS_THICKNESS, MIN_TEXT_SCALE, MIN_UI_SCALE, UiScaling,
    descriptor, validate_component,
};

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

/// Register the accessibility settings component, its resources and the input-remapping screen with `app`.
///
/// # Errors
///
/// The error of registering a component or of [`crate::remap_ui::register`].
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
