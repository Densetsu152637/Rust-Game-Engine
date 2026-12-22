use super::*;
use crate::vulkan::{self, GraphicsRequest, VulkanGraphics};
use openxr as xr;
use std::sync::{Arc, Mutex, MutexGuard};

mod actions;
mod frame;

use actions::Actions;

// HAL textures keep this owner alive through deferred GPU resource cleanup.
// The callback runs before the Vulkan device that owns the texture dies.
struct SwapchainOwner {
    handle: Mutex<xr::Swapchain<xr::Vulkan>>,
    // xr::Swapchain retains its session/instance, but not our library guard.
    _library: crate::negotiate::LibraryGuard,
}
impl SwapchainOwner {
    fn lock(&self) -> Result<MutexGuard<'_, xr::Swapchain<xr::Vulkan>>, XrError> {
        self.handle
            .lock()
            .map_err(|_| XrError::Render("XR swapchain lock poisoned".into()))
    }
}

// Publish only a complete stereo pair; failures drop all temporary owners.
fn build_stereo<T, E>(mut build: impl FnMut(Eye) -> Result<T, E>) -> Result<[T; 2], E> {
    Ok([build(Eye::Left)?, build(Eye::Right)?])
}

fn clear_inactive_input(
    lifecycle: &SessionLifecycle,
    controls: &mut XrControllerState,
    tracking: &mut XrTracking,
) {
    if lifecycle.phase() != crate::SessionPhase::Focused || !lifecycle.frame_loop_active() {
        clear_input(controls, tracking);
    }
}

fn clear_input(controls: &mut XrControllerState, tracking: &mut XrTracking) {
    *controls = XrControllerState::default();
    *tracking = XrTracking {
        frame: tracking.frame,
        ..Default::default()
    };
}

// A failed image ownership step leaves acquire/wait/release progress
// unknown. Recreate the session rather than retrying a half-acquired pair.
fn guard_image_ownership<T>(
    result: Result<T, XrError>,
    lifecycle: &mut SessionLifecycle,
    controls: &mut XrControllerState,
    tracking: &mut XrTracking,
) -> Result<T, XrError> {
    if let Err(error) = &result {
        lifecycle.on_lost(format!(
            "swapchain image ownership failed: {error}; recreate the session"
        ));
        clear_input(controls, tracking);
    }
    result
}

struct EyeSwapchain {
    views: Vec<wgpu::TextureView>,
    textures: Vec<wgpu::Texture>,
    owner: Arc<SwapchainOwner>,
    // Public render targets use wgpu-owned memory, never runtime images.
    target: crate::render::EyeRenderTexture,
    extent: [u32; 2],
    format: wgpu::TextureFormat,
}

/// An OpenXR session rendering through a wgpu device. Field order is the
/// teardown order: swapchains and spaces, then the session, then Vulkan,
/// then the OpenXR instance and finally its library. Imported-image
/// callbacks also retain runtime owners through deferred GPU cleanup.
#[must_use]
pub struct XrSession {
    swapchains: Vec<EyeSwapchain>,
    mirror: Option<MirrorBlit>,
    actions: Actions,
    head_space: xr::Space,
    base_space: xr::Space,
    frame_stream: xr::FrameStream<xr::Vulkan>,
    frame_waiter: xr::FrameWaiter,
    session: xr::Session<xr::Vulkan>,
    graphics: VulkanGraphics,
    system: XrSystem,
    config: XrSessionConfig,
    reference_space: ReferenceSpace,
    lifecycle: SessionLifecycle,
    events: xr::EventDataBuffer,
    tracking: XrTracking,
    controls: XrControllerState,
    notes: Vec<String>,
    instance: XrInstance,
}

impl XrSession {
    /// Create the Vulkan device through the runtime, the session, the
    /// engine action set and the reference spaces. The session starts in
    /// `idle`; call [`Self::poll_events`] every host frame.
    ///
    /// # Errors
    ///
    /// [`XrError::InvalidInput`] for a bad `render_scale`, clip range or eye
    /// count, [`XrError::Unavailable`] when the runtime or GPU cannot provide
    /// the Vulkan binding, and [`XrError::Runtime`] when an OpenXR call fails.
    pub fn create(
        instance: XrInstance,
        system: XrSystem,
        config: XrSessionConfig,
    ) -> Result<Self, XrError> {
        config.validate()?;
        if system.eyes.len() != 2 {
            return Err(XrError::InvalidInput(
                "a stereo session requires exactly two eyes".into(),
            ));
        }
        instance
            .check_graphics(&system)
            .map_err(XrError::Unavailable)?;
        let unavailable = |reason: String| {
            XrError::Unavailable(XrStatus::GraphicsBindingUnavailable {
                runtime: instance.runtime().to_owned(),
                reason,
            })
        };
        let request = GraphicsRequest {
            features: config.features,
            limits: config.limits.clone(),
        };
        let graphics = vulkan::create_graphics(&instance.instance, system.id, &request)
            .map_err(unavailable)?;
        let (session, frame_waiter, frame_stream) =
            vulkan::create_session(&instance.instance, system.id, &graphics)
                .map_err(runtime("xrCreateSession"))?;
        let mut notes = Vec::new();
        let actions = Actions::new(&instance.instance, &session, &mut notes)?;
        let available = session
            .enumerate_reference_spaces()
            .map_err(runtime("xrEnumerateReferenceSpaces"))?;
        let reference_space = if config.reference_space == ReferenceSpace::Stage
            && !available.contains(&xr::ReferenceSpaceType::STAGE)
        {
            notes.push("STAGE reference space unavailable; using LOCAL".into());
            ReferenceSpace::Local
        } else {
            config.reference_space
        };
        let base_type = match reference_space {
            ReferenceSpace::Stage => xr::ReferenceSpaceType::STAGE,
            ReferenceSpace::Local => xr::ReferenceSpaceType::LOCAL,
        };
        let base_space = session
            .create_reference_space(base_type, xr::Posef::IDENTITY)
            .map_err(runtime("xrCreateReferenceSpace"))?;
        let head_space = session
            .create_reference_space(xr::ReferenceSpaceType::VIEW, xr::Posef::IDENTITY)
            .map_err(runtime("xrCreateReferenceSpace"))?;
        Ok(Self {
            swapchains: Vec::new(),
            mirror: None,
            actions,
            head_space,
            base_space,
            frame_stream,
            frame_waiter,
            session,
            graphics,
            system,
            config,
            reference_space,
            lifecycle: SessionLifecycle::default(),
            events: xr::EventDataBuffer::new(),
            tracking: XrTracking::default(),
            controls: XrControllerState::default(),
            notes,
            instance,
        })
    }
    /// The wgpu device every XR render resource must come from.
    pub fn device(&self) -> &wgpu::Device {
        &self.graphics.device
    }
    /// The queue the XR runtime was given.
    pub fn queue(&self) -> &wgpu::Queue {
        &self.graphics.queue
    }
    /// Adapter of the GPU the runtime selected.
    pub fn adapter(&self) -> &wgpu::Adapter {
        &self.graphics.adapter
    }
    /// The wgpu instance adopted from the runtime's Vulkan instance.
    pub fn wgpu_instance(&self) -> &wgpu::Instance {
        &self.graphics.instance
    }
    /// Vulkan API version of the runtime-created instance.
    pub fn vulkan_api_version(&self) -> u32 {
        self.graphics.api_version
    }
    /// The headset system this session renders to.
    pub fn system(&self) -> &XrSystem {
        &self.system
    }
    /// The reference space in use (STAGE falls back to LOCAL).
    pub fn reference_space(&self) -> ReferenceSpace {
        self.reference_space
    }
    /// Rejected interaction profiles and fallbacks, for diagnostics.
    pub fn notes(&self) -> &[String] {
        &self.notes
    }
    /// Head and hand poses sampled by the last frame.
    pub fn tracking(&self) -> &XrTracking {
        &self.tracking
    }
    /// Controller input sampled by the last frame.
    pub fn controls(&self) -> XrControllerState {
        self.controls
    }
    /// The session state machine.
    pub fn lifecycle(&self) -> &SessionLifecycle {
        &self.lifecycle
    }
    /// The session must be dropped (exited or lost).
    pub fn is_finished(&self) -> bool {
        self.lifecycle.is_finished()
    }
    /// The session phase, or why the session was lost.
    pub fn status(&self) -> XrStatus {
        let runtime = self.instance.runtime().to_owned();
        match self.lifecycle.lost_reason() {
            Some(reason) => XrStatus::SessionLost {
                runtime,
                reason: reason.to_owned(),
            },
            None => XrStatus::Session {
                runtime,
                phase: self.lifecycle.phase(),
            },
        }
    }

    /// Drain runtime events and perform lifecycle transitions.
    ///
    /// # Errors
    ///
    /// [`XrError::Runtime`] when polling, beginning or ending the session fails.
    pub fn poll_events(&mut self) -> Result<(), XrError> {
        enum Kind {
            State(xr::SessionState),
            InstanceLoss,
            Other,
        }
        loop {
            let kind = match self.instance.instance.poll_event(&mut self.events) {
                Ok(Some(xr::Event::SessionStateChanged(e))) => Kind::State(e.state()),
                Ok(Some(xr::Event::InstanceLossPending(_))) => Kind::InstanceLoss,
                Ok(Some(_)) => Kind::Other,
                Ok(None) => return Ok(()),
                Err(result) => return self.fail("xrPollEvent", result),
            };
            let action = match kind {
                Kind::State(state) => self.lifecycle.on_state_changed(state),
                Kind::InstanceLoss => self.lifecycle.on_instance_loss_pending(),
                Kind::Other => LifecycleAction::None,
            };
            clear_inactive_input(&self.lifecycle, &mut self.controls, &mut self.tracking);
            match action {
                LifecycleAction::BeginSession => match self
                    .session
                    .begin(xr::ViewConfigurationType::PRIMARY_STEREO)
                {
                    Ok(_) => self.lifecycle.began(),
                    Err(result) => return self.fail("xrBeginSession", result),
                },
                LifecycleAction::EndSession => match self.session.end() {
                    Ok(_) => self.lifecycle.ended(),
                    Err(result) => return self.fail("xrEndSession", result),
                },
                LifecycleAction::DestroySession
                | LifecycleAction::SessionLost
                | LifecycleAction::None => {}
            }
        }
    }
    /// Record loss for loss results; always return the error.
    fn fail<T>(&mut self, operation: &'static str, result: sys::Result) -> Result<T, XrError> {
        if matches!(
            result,
            sys::Result::ERROR_SESSION_LOST | sys::Result::ERROR_INSTANCE_LOST
        ) {
            self.lifecycle
                .on_lost(format!("{operation} returned {}", result_name(result)));
        }
        clear_input(&mut self.controls, &mut self.tracking);
        Err(XrError::Runtime { operation, result })
    }
    /// Ask the runtime to end the session; keep calling
    /// [`Self::poll_events`] until [`Self::is_finished`].
    ///
    /// # Errors
    ///
    /// [`XrError::Runtime`] when `xrRequestExitSession` fails for a reason other
    /// than the session not running.
    pub fn request_exit(&mut self) -> Result<(), XrError> {
        let action = self.lifecycle.request_exit();
        clear_inactive_input(&self.lifecycle, &mut self.controls, &mut self.tracking);
        match action {
            ExitRequest::DestroyNow => Ok(()),
            ExitRequest::RequestExitSession => match self.session.request_exit() {
                Ok(()) | Err(sys::Result::ERROR_SESSION_NOT_RUNNING) => Ok(()),
                Err(result) => self.fail("xrRequestExitSession", result),
            },
        }
    }
    /// Vibrate one controller.
    ///
    /// # Errors
    ///
    /// [`XrError::InvalidInput`] for [`XrHapticTarget::Both`] and
    /// [`XrError::Runtime`] when the runtime rejects the vibration.
    pub fn apply_haptic(&self, pulse: &XrHapticPulse) -> Result<(), XrError> {
        let hand = match pulse.hand {
            XrHapticTarget::Left => 0,
            XrHapticTarget::Right => 1,
            XrHapticTarget::Both => {
                return Err(XrError::InvalidInput(
                    "resolve Both into one pulse per hand".into(),
                ));
            }
        };
        let amplitude = pulse.amplitude.clamp(0.0, 1.0);
        let duration = if pulse.duration_ms > 0.0 {
            xr::Duration::from_nanos((f64::from(pulse.duration_ms) * 1.0e6) as i64)
        } else {
            xr::Duration::MIN_HAPTIC
        };
        let vibration = xr::HapticVibration::new()
            .amplitude(amplitude)
            .duration(duration)
            .frequency(pulse.frequency_hz.max(0.0));
        self.actions
            .haptic
            .apply_feedback(&self.session, self.actions.hands[hand], &vibration)
            .map_err(runtime("xrApplyHapticFeedback"))
    }
}

impl Drop for XrSession {
    fn drop(&mut self) {
        // No runtime image is exposed to callers. Wait for our internal
        // submissions, destroy imports, then collect deferred resources.
        // Each HAL callback also retains the swapchain/session/library
        // until wgpu actually destroys the imported image wrapper.
        let _ = self.graphics.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        for swapchain in &self.swapchains {
            for texture in &swapchain.textures {
                texture.destroy();
            }
        }
        self.swapchains.clear();
        let _ = self.graphics.device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
    }
}
#[cfg(test)]
mod tests;
