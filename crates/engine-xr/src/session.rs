//! A running OpenXR session: lifecycle, action input, tracking, haptics and
//! the per-frame wait/begin/render/end loop with per-eye swapchains.
use crate::{
    input::{self, ActionId, Hand},
    lifecycle::{ExitRequest, LifecycleAction, SessionLifecycle},
    render::{Eye, MirrorBlit, XrFrameContext, XrRenderTarget, XrViewRenderer},
    result_name,
    runtime::{XrInstance, XrSystem},
    status::XrStatus,
    view::{Pose, XrView, scaled_extent},
};
use engine_project::xr::{
    XrControllerState, XrHandControls, XrHapticPulse, XrHapticTarget, XrPose, XrTracking,
};
use openxr::sys;

/// Reference space for poses and the projection layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReferenceSpace {
    #[default]
    /// The runtime's room-scale space, centred on the play area's floor.
    Stage,
    /// A seated space whose origin is near the initial head position.
    Local,
}

/// Session creation options.
#[derive(Clone, Debug)]
pub struct XrSessionConfig {
    /// Requested reference space; `Stage` falls back to `Local`.
    pub reference_space: ReferenceSpace,
    /// Multiplier on the recommended per-eye resolution, in [0.25, 2].
    pub render_scale: f32,
    /// Near clip distance in metres, above zero.
    pub near: f32,
    /// Far clip distance in metres, above `near`.
    pub far: f32,
    /// Features and limits the renderer needs on the XR device.
    pub features: wgpu::Features,
    /// Limits the XR device must satisfy.
    pub limits: wgpu::Limits,
}
impl Default for XrSessionConfig {
    fn default() -> Self {
        Self {
            reference_space: ReferenceSpace::Stage,
            render_scale: 1.0,
            near: 0.05,
            far: 1000.0,
            features: wgpu::Features::empty(),
            limits: wgpu::Limits::default(),
        }
    }
}
impl XrSessionConfig {
    fn validate(&self) -> Result<(), XrError> {
        let scale_ok = self.render_scale.is_finite() && (0.25..=2.0).contains(&self.render_scale);
        let clip_ok = self.near.is_finite()
            && self.far.is_finite()
            && self.near > 0.0
            && self.far > self.near;
        if scale_ok && clip_ok {
            Ok(())
        } else {
            Err(XrError::InvalidInput(
                "render_scale must be in [0.25, 2] and 0 < near < far".into(),
            ))
        }
    }
}

/// Session and frame failures.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum XrError {
    /// XR is not available; the status says exactly why.
    #[error("{0}")]
    Unavailable(XrStatus),
    /// An OpenXR call failed.
    #[error("{operation} failed with {name}: {result}", name = result_name(*.result))]
    Runtime {
        /// Name of the OpenXR function that failed.
        operation: &'static str,
        /// The code it returned.
        result: sys::Result,
    },
    /// The caller passed an argument or configuration that is not allowed.
    #[error("{0}")]
    InvalidInput(String),
    /// The renderer or a GPU step failed.
    #[error("{0}")]
    Render(String),
}
fn runtime(operation: &'static str) -> impl Fn(sys::Result) -> XrError {
    move |result| XrError::Runtime { operation, result }
}

/// Outcome of one [`XrSession::frame`] call.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameReport {
    /// A frame was waited, begun and ended.
    pub submitted: bool,
    /// The renderer drew both eyes and a projection layer was submitted.
    pub rendered: bool,
    /// Predicted display time (OpenXR `XrTime`, nanoseconds).
    pub predicted_display_time_ns: i64,
    /// Left then right eye, when the views were located.
    pub views: Vec<XrView>,
}

/// Where the desktop mirror goes this frame.
pub struct MirrorTarget<'a> {
    /// Which eye is copied to the desktop.
    pub eye: Eye,
    /// A view on a texture created from [`XrSession::device`].
    pub view: &'a wgpu::TextureView,
    /// Format of `view`.
    pub format: wgpu::TextureFormat,
}

#[cfg(any(windows, target_os = "linux"))]
pub use live::XrSession;
#[cfg(not(any(windows, target_os = "linux")))]
pub use unsupported::XrSession;

#[cfg(not(any(windows, target_os = "linux")))]
mod unsupported {
    use super::*;
    /// Sessions need the Vulkan binding, built only for Windows and Linux.
    #[must_use]
    pub struct XrSession(std::convert::Infallible);
    impl XrSession {
        /// Always fails on this platform.
        ///
        /// # Errors
        ///
        /// [`XrError::Unavailable`] in every case.
        pub fn create(
            instance: XrInstance,
            _: XrSystem,
            _: XrSessionConfig,
        ) -> Result<Self, XrError> {
            Err(XrError::Unavailable(XrStatus::GraphicsBindingUnavailable {
                runtime: instance.runtime().to_owned(),
                reason: "the engine's Vulkan XR binding is built only for Windows and Linux".into(),
            }))
        }
        /// Uninhabited: no session exists on this platform.
        pub fn status(&self) -> XrStatus {
            match self.0 {}
        }
        /// Uninhabited: no session exists on this platform.
        pub fn tracking(&self) -> &XrTracking {
            match self.0 {}
        }
        /// Uninhabited: no session exists on this platform.
        pub fn controls(&self) -> XrControllerState {
            match self.0 {}
        }
        /// Uninhabited: no session exists on this platform.
        ///
        /// # Errors
        ///
        /// Never returns: there is no session to call it on.
        pub fn apply_haptic(&self, _: &XrHapticPulse) -> Result<(), XrError> {
            match self.0 {}
        }
    }
}

#[cfg(any(windows, target_os = "linux"))]
mod live;
