//! Per-view settings of the post effects and their shared host handle.

use crate::error::{PostEffectsError, Result, check_setting};
use crate::{MAX_BLUR_RADIUS_PIXELS, MAX_SHUTTER_SCALE};
use engine_render_pipeline::ViewId;
use std::collections::HashMap;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

/// Relative local luma threshold and fraction of the edge-directed blend.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpatialAaSettings {
    /// Relative local luma contrast, `0..=1`, above which a pixel is an edge.
    pub edge_threshold: f32,
    /// Fraction, `0..=1`, of the edge-directed blend applied at an edge.
    pub strength: f32,
}

impl Default for SpatialAaSettings {
    fn default() -> Self {
        Self {
            edge_threshold: 0.12,
            strength: 0.75,
        }
    }
}

impl SpatialAaSettings {
    /// Checks every field against its documented range.
    ///
    /// # Errors
    ///
    /// [`PostEffectsError::InvalidSettings`] when a field is non-finite or out
    /// of range.
    pub fn validate(&self) -> Result<()> {
        check_setting(
            self.edge_threshold.is_finite() && (0.0..=1.0).contains(&self.edge_threshold),
            || "spatial AA edge threshold must be 0..=1".into(),
        )?;
        check_setting(
            self.strength.is_finite() && (0.0..=1.0).contains(&self.strength),
            || "spatial AA strength must be 0..=1".into(),
        )
    }
}

/// Focus is a positive distance in view-space units. A pixel at the focus
/// distance is sharp; pixels `focus_range` or more away reach maximum radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthOfFieldSettings {
    /// Positive view-space distance that is in focus.
    pub focus_distance: f32,
    /// Positive view-space distance from the focus to maximum blur.
    pub focus_range: f32,
    /// Largest blur radius, `0..=`[`MAX_BLUR_RADIUS_PIXELS`] output pixels;
    /// zero turns the effect off.
    pub max_radius_pixels: f32,
    /// Maximum accepted depth separation between a sample and centre in
    /// view-space units. Prevents blur crossing a silhouette.
    pub edge_tolerance: f32,
}

impl Default for DepthOfFieldSettings {
    fn default() -> Self {
        Self {
            focus_distance: 5.0,
            focus_range: 3.0,
            max_radius_pixels: 8.0,
            edge_tolerance: 0.5,
        }
    }
}

impl DepthOfFieldSettings {
    /// Checks every field against its documented range.
    ///
    /// # Errors
    ///
    /// [`PostEffectsError::InvalidSettings`] when a field is non-finite or out
    /// of range.
    pub fn validate(&self) -> Result<()> {
        check_setting(
            self.focus_distance.is_finite() && self.focus_distance > 0.0,
            || "focus distance must be positive and finite".into(),
        )?;
        check_setting(
            self.focus_range.is_finite() && self.focus_range > 0.0,
            || "focus range must be positive and finite".into(),
        )?;
        check_setting(
            self.max_radius_pixels.is_finite()
                && (0.0..=MAX_BLUR_RADIUS_PIXELS).contains(&self.max_radius_pixels),
            || format!("DOF radius must be 0..={MAX_BLUR_RADIUS_PIXELS} pixels"),
        )?;
        check_setting(
            self.edge_tolerance.is_finite() && self.edge_tolerance >= 0.0,
            || "DOF edge tolerance must be nonnegative and finite".into(),
        )
    }
}

/// Symmetric camera shutter along the current-to-previous motion vector.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionBlurSettings {
    /// Fraction of the frame's motion the shutter covers,
    /// `0..=`[`MAX_SHUTTER_SCALE`]; zero turns the effect off.
    pub shutter_scale: f32,
    /// Largest blur radius, `0..=`[`MAX_BLUR_RADIUS_PIXELS`] output pixels;
    /// zero turns the effect off.
    pub max_radius_pixels: f32,
    /// Maximum accepted view-space depth separation along the blur path.
    pub edge_tolerance: f32,
}

impl Default for MotionBlurSettings {
    fn default() -> Self {
        Self {
            shutter_scale: 0.5,
            max_radius_pixels: 16.0,
            edge_tolerance: 0.5,
        }
    }
}

impl MotionBlurSettings {
    /// Checks every field against its documented range.
    ///
    /// # Errors
    ///
    /// [`PostEffectsError::InvalidSettings`] when a field is non-finite or out
    /// of range.
    pub fn validate(&self) -> Result<()> {
        check_setting(
            self.shutter_scale.is_finite()
                && (0.0..=MAX_SHUTTER_SCALE).contains(&self.shutter_scale),
            || format!("shutter scale must be 0..={MAX_SHUTTER_SCALE}"),
        )?;
        check_setting(
            self.max_radius_pixels.is_finite()
                && (0.0..=MAX_BLUR_RADIUS_PIXELS).contains(&self.max_radius_pixels),
            || format!("motion blur radius must be 0..={MAX_BLUR_RADIUS_PIXELS} pixels"),
        )?;
        check_setting(
            self.edge_tolerance.is_finite() && self.edge_tolerance >= 0.0,
            || "motion blur edge tolerance must be nonnegative and finite".into(),
        )
    }
}

#[derive(Default)]
struct ViewSettings {
    dof: HashMap<ViewId, DepthOfFieldSettings>,
    motion: HashMap<ViewId, MotionBlurSettings>,
    spatial_aa: HashMap<ViewId, SpatialAaSettings>,
}

/// Inserts `settings` for `view`, or removes the view's entry for `None`.
fn store<T>(map: &mut HashMap<ViewId, T>, view: ViewId, settings: Option<T>) {
    match settings {
        Some(settings) => {
            map.insert(view, settings);
        }
        None => {
            map.remove(&view);
        }
    }
}

/// Cloneable host handle. Absence of per-view settings makes the feature a
/// no-op even if its descriptor is enabled for that view.
///
/// ```
/// use engine_render_pipeline::ViewId;
/// use engine_render_post_effects::{DepthOfFieldSettings, PostEffects};
///
/// let controls = PostEffects::default();
/// let view = ViewId(0);
/// controls.set_dof(view, Some(DepthOfFieldSettings::default()))?;
/// let rejected = DepthOfFieldSettings { focus_range: 0.0, ..Default::default() };
/// assert!(controls.set_dof(view, Some(rejected)).is_err());
/// # Ok::<(), engine_render_post_effects::PostEffectsError>(())
/// ```
#[derive(Clone, Default)]
pub struct PostEffects(Arc<RwLock<ViewSettings>>);

impl PostEffects {
    fn read(&self) -> Result<RwLockReadGuard<'_, ViewSettings>> {
        self.0
            .read()
            .map_err(|_| PostEffectsError::LockPoisoned("post effects"))
    }

    fn write(&self) -> Result<RwLockWriteGuard<'_, ViewSettings>> {
        self.0
            .write()
            .map_err(|_| PostEffectsError::LockPoisoned("post effects"))
    }

    /// Sets the view's spatial AA, or turns it off with `None`.
    ///
    /// # Errors
    ///
    /// [`PostEffectsError::InvalidSettings`] for settings that fail
    /// [`SpatialAaSettings::validate`], and [`PostEffectsError::LockPoisoned`]
    /// after a panic while the controls were locked. Nothing changes then.
    pub fn set_spatial_aa(&self, view: ViewId, settings: Option<SpatialAaSettings>) -> Result<()> {
        if let Some(settings) = settings {
            settings.validate()?;
        }
        store(&mut self.write()?.spatial_aa, view, settings);
        Ok(())
    }

    /// The view's spatial AA settings, `None` when it is off.
    ///
    /// # Errors
    ///
    /// [`PostEffectsError::LockPoisoned`] after a panic while the controls
    /// were locked.
    pub fn spatial_aa(&self, view: ViewId) -> Result<Option<SpatialAaSettings>> {
        Ok(self.read()?.spatial_aa.get(&view).copied())
    }

    /// Sets the view's depth of field, or turns it off with `None`.
    ///
    /// # Errors
    ///
    /// [`PostEffectsError::InvalidSettings`] for settings that fail
    /// [`DepthOfFieldSettings::validate`], and
    /// [`PostEffectsError::LockPoisoned`] after a panic while the controls
    /// were locked. Nothing changes then.
    pub fn set_dof(&self, view: ViewId, settings: Option<DepthOfFieldSettings>) -> Result<()> {
        if let Some(settings) = settings {
            settings.validate()?;
        }
        store(&mut self.write()?.dof, view, settings);
        Ok(())
    }

    /// Sets the view's motion blur, or turns it off with `None`.
    ///
    /// # Errors
    ///
    /// [`PostEffectsError::InvalidSettings`] for settings that fail
    /// [`MotionBlurSettings::validate`], and [`PostEffectsError::LockPoisoned`]
    /// after a panic while the controls were locked. Nothing changes then.
    pub fn set_motion_blur(
        &self,
        view: ViewId,
        settings: Option<MotionBlurSettings>,
    ) -> Result<()> {
        if let Some(settings) = settings {
            settings.validate()?;
        }
        store(&mut self.write()?.motion, view, settings);
        Ok(())
    }

    pub(crate) fn dof(&self, view: ViewId) -> Result<Option<DepthOfFieldSettings>> {
        Ok(self.read()?.dof.get(&view).copied())
    }

    pub(crate) fn motion(&self, view: ViewId) -> Result<Option<MotionBlurSettings>> {
        Ok(self.read()?.motion.get(&view).copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_nonfinite_and_out_of_range_settings() {
        assert!(matches!(
            SpatialAaSettings {
                edge_threshold: f32::NAN,
                ..Default::default()
            }
            .validate(),
            Err(PostEffectsError::InvalidSettings(_))
        ));
        assert!(matches!(
            SpatialAaSettings {
                strength: 1.1,
                ..Default::default()
            }
            .validate(),
            Err(PostEffectsError::InvalidSettings(_))
        ));
        assert!(matches!(
            DepthOfFieldSettings {
                focus_distance: f32::NAN,
                ..Default::default()
            }
            .validate(),
            Err(PostEffectsError::InvalidSettings(_))
        ));
        assert!(matches!(
            DepthOfFieldSettings {
                max_radius_pixels: MAX_BLUR_RADIUS_PIXELS + 1.0,
                ..Default::default()
            }
            .validate(),
            Err(PostEffectsError::InvalidSettings(_))
        ));
        assert!(matches!(
            MotionBlurSettings {
                shutter_scale: -1.0,
                ..Default::default()
            }
            .validate(),
            Err(PostEffectsError::InvalidSettings(_))
        ));
        assert!(matches!(
            MotionBlurSettings {
                edge_tolerance: f32::INFINITY,
                ..Default::default()
            }
            .validate(),
            Err(PostEffectsError::InvalidSettings(_))
        ));
    }

    #[test]
    fn controls_keep_views_independent_and_reject_without_mutation() {
        let controls = PostEffects::default();
        let a = ViewId(3);
        let b = ViewId(4);
        controls
            .set_dof(a, Some(DepthOfFieldSettings::default()))
            .unwrap();
        assert!(controls.dof(a).unwrap().is_some());
        assert!(controls.dof(b).unwrap().is_none());
        assert!(matches!(
            controls.set_dof(
                a,
                Some(DepthOfFieldSettings {
                    focus_range: 0.0,
                    ..Default::default()
                })
            ),
            Err(PostEffectsError::InvalidSettings(_))
        ));
        assert!(controls.dof(a).unwrap().is_some());
        controls.set_dof(a, None).unwrap();
        assert!(controls.dof(a).unwrap().is_none());
        controls
            .set_spatial_aa(a, Some(SpatialAaSettings::default()))
            .unwrap();
        assert!(controls.spatial_aa(a).unwrap().is_some());
        assert!(controls.spatial_aa(b).unwrap().is_none());
        controls.set_spatial_aa(a, None).unwrap();
        assert!(controls.spatial_aa(a).unwrap().is_none());
    }

    #[test]
    fn controls_report_a_poisoned_lock() {
        let controls = PostEffects::default();
        let held = controls.clone();
        let panicked = std::thread::spawn(move || {
            let _guard = held.0.write().unwrap();
            panic!("poison the post-effects lock");
        })
        .join();
        assert!(panicked.is_err());
        assert!(matches!(
            controls.dof(ViewId(0)),
            Err(PostEffectsError::LockPoisoned("post effects"))
        ));
        assert!(matches!(
            controls.set_dof(ViewId(0), None),
            Err(PostEffectsError::LockPoisoned("post effects"))
        ));
    }
}
