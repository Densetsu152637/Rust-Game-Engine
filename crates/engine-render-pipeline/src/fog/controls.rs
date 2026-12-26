//! The host's handle to the fog of every view.

use super::volume::{FogVolume, MAX_FOG_VOLUMES};
use super::{FogFrame, ShaftBudget};
use crate::error::{Error, Result, ensure};
use crate::view::ViewId;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// Where a view's camera is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FogPlacement {
    /// In the air: the fog lies between the camera and everything it sees.
    AroundCamera,
    /// Under water: the fog exists only beyond the water surface.
    BeyondWater,
}

/// The fog of one view.
#[derive(Clone, Debug)]
pub(super) struct ViewFog {
    pub(super) frame: FogFrame,
    pub(super) volumes: Arc<[FogVolume]>,
    pub(super) placement: FogPlacement,
    pub(super) budget: Option<ShaftBudget>,
}

impl ViewFog {
    /// Whether the fog changes any pixel at all.
    pub(super) fn is_visible(&self) -> bool {
        self.frame.settings.is_visible() || !self.volumes.is_empty()
    }
}

/// Cloneable host handle holding per-view fog settings and volumes. A view without
/// an entry draws nothing even when the feature is enabled.
#[derive(Clone, Default)]
pub struct FogControls(Arc<RwLock<HashMap<ViewId, ViewFog>>>);

impl FogControls {
    /// Replace the fog of `view` with one without volumes (`Some`), or clear it with
    /// its volumes (`None`). Invalid settings leave the previous state untouched.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for an invalid frame and
    /// [`Error::Poisoned`](crate::Error::Poisoned) if the lock is poisoned.
    pub fn set(&self, view: ViewId, frame: Option<FogFrame>) -> Result<()> {
        match frame {
            Some(frame) => self.set_with_volumes(view, frame, Vec::new()),
            None => {
                self.0
                    .write()
                    .map_err(|_| Error::Poisoned("fog controls"))?
                    .remove(&view);
                Ok(())
            }
        }
    }

    /// Replace the fog of `view` with `frame` and `volumes`, whose transforms are in
    /// the view's world space. Volumes use the lighting of `frame`; with a zero
    /// density there they are the only fog. Invalid input leaves the previous state
    /// untouched.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`](crate::Error::Invalid) for an invalid frame or
    /// volume or more than [`MAX_FOG_VOLUMES`] volumes, and
    /// [`Error::Poisoned`](crate::Error::Poisoned) if the lock is poisoned.
    pub fn set_with_volumes(
        &self,
        view: ViewId,
        frame: FogFrame,
        volumes: Vec<FogVolume>,
    ) -> Result<()> {
        self.store(view, frame, volumes, FogPlacement::AroundCamera, None)
    }

    /// Replace fog as in [`Self::set_with_volumes`], capping an existing grid.
    /// A frame with no grid still uses analytic fog. Ordinary setters clear the cap.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::set_with_volumes`] or invalid budget.
    pub fn set_with_budget(
        &self,
        view: ViewId,
        frame: FogFrame,
        volumes: Vec<FogVolume>,
        budget: ShaftBudget,
    ) -> Result<()> {
        budget.validate()?;
        let placement = FogPlacement::AroundCamera;
        self.store(view, frame, volumes, placement, Some(budget))
    }

    /// Like [`Self::set_with_volumes`], for a camera under water. The water's own
    /// fog fills the space in front of the camera, so `engine.fog` leaves opaque and
    /// blended surfaces alone, and only what is seen through the water surface from
    /// below is fogged, by the path beyond the surface.
    ///
    /// # Errors
    ///
    /// The errors of [`Self::set_with_volumes`].
    pub fn set_submerged(
        &self,
        view: ViewId,
        frame: FogFrame,
        volumes: Vec<FogVolume>,
    ) -> Result<()> {
        self.store(view, frame, volumes, FogPlacement::BeyondWater, None)
    }

    fn store(
        &self,
        view: ViewId,
        frame: FogFrame,
        volumes: Vec<FogVolume>,
        placement: FogPlacement,
        budget: Option<ShaftBudget>,
    ) -> Result<()> {
        let frame = FogFrame::new(frame.settings, frame.camera_position, frame.time)?;
        ensure!(
            volumes.len() <= MAX_FOG_VOLUMES,
            "a view accepts at most {MAX_FOG_VOLUMES} fog volumes, not {}",
            volumes.len()
        );
        volumes.iter().try_for_each(FogVolume::validate)?;
        self.0
            .write()
            .map_err(|_| Error::Poisoned("fog controls"))?
            .insert(
                view,
                ViewFog {
                    frame,
                    volumes: volumes.into(),
                    placement,
                    budget,
                },
            );
        Ok(())
    }

    pub(super) fn view(&self, view: ViewId) -> Result<Option<ViewFog>> {
        Ok(self
            .0
            .read()
            .map_err(|_| Error::Poisoned("fog controls"))?
            .get(&view)
            .cloned())
    }

    /// The fog around the camera of `view`, if any. `None` for a view set with
    /// [`Self::set_submerged`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Poisoned`](crate::Error::Poisoned) if the lock is poisoned.
    pub fn get(&self, view: ViewId) -> Result<Option<FogFrame>> {
        Ok(self
            .view(view)?
            .filter(|fog| fog.placement == FogPlacement::AroundCamera)
            .map(|fog| fog.frame))
    }

    /// The fog beyond the water surface of a view set with [`Self::set_submerged`].
    ///
    /// # Errors
    ///
    /// Returns [`Error::Poisoned`](crate::Error::Poisoned) if the lock is poisoned.
    pub fn submerged(&self, view: ViewId) -> Result<Option<FogFrame>> {
        Ok(self
            .view(view)?
            .filter(|fog| fog.placement == FogPlacement::BeyondWater)
            .map(|fog| fog.frame))
    }

    /// The fog volumes of `view`; empty without any.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Poisoned`](crate::Error::Poisoned) if the lock is poisoned.
    pub fn volumes(&self, view: ViewId) -> Result<Arc<[FogVolume]>> {
        Ok(self
            .view(view)?
            .map_or_else(|| Arc::from([]), |fog| fog.volumes))
    }

    /// Number of views with a fog, submerged ones included.
    pub fn view_count(&self) -> usize {
        self.0.read().map_or(0, |views| views.len())
    }
}
