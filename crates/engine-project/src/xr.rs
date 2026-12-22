//! Authored PC VR settings plus the plain data an XR host (crate `engine-xr`)
//! exchanges with gameplay: tracking poses, controller input, haptic requests
//! and the honest runtime status. This module never talks to OpenXR itself.
//!
//! * [`XrSettings`] (`engine.XrSettings`) is authored on the entity whose
//!   `Transform` is the tracking-space origin (the "rig"). At most one entity
//!   may have an enabled `XrSettings`.
//! * [`XrTracking`] is a resource the host updates every XR frame. Poses are in
//!   the selected reference space (metres, right-handed, +Y up, -Z forward).
//! * Controller buttons and axes reach authored actions through `XR:` binding
//!   tokens and the [`XrInputSource`] device (see [`crate::input::XR_DEVICE_ID`]).
//! * [`request_haptic`] (native) and the `engine.xr.haptic` event handler
//!   (authored `EventBindings`) queue vibration requests the host drains.
use crate::{
    EngineEvent, Error, Result,
    input::{DeviceDescriptor, DeviceSample, InputSource, xr_device_descriptor},
};
use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

use engine_project_core::xr::component::{invalid, within};
pub use engine_project_core::xr::{
    XR_SETTINGS_COMPONENT, XrHapticDefaults, XrMirrorMode, XrReferenceSpace, XrSettings, descriptor,
};

/// Event handler that turns an event payload into a haptic request.
pub const XR_HAPTIC_HANDLER: &str = "engine.xr.haptic";
/// Bound on queued, undrained haptic requests.
pub const MAX_QUEUED_HAPTICS: usize = 64;
/// Bound on the status reason carried in snapshots.
pub const MAX_STATUS_REASON: usize = 4096;

/// Register the typed component adapter and the `engine.xr.haptic` handler.
///
/// # Errors
///
/// The errors of [`crate::register_component`] and [`crate::register_event_handler`], for
/// example when either is already registered.
pub fn register(app: &mut engine_core::EngineApp) -> Result<()> {
    crate::register_component::<XrSettings>(app, XR_SETTINGS_COMPONENT, 1)?;
    crate::register_event_handler(app, XR_HAPTIC_HANDLER, haptic_event)
}

/// The single enabled `XrSettings` and its rig entity, if any.
///
/// # Errors
///
/// `xr.settings.invalid` when an enabled component is out of range or a second one is enabled.
pub fn active_settings(world: &World) -> Result<Option<(Entity, XrSettings)>> {
    let mut found = None;
    for entity in crate::walk::with::<XrSettings>(world) {
        if let Some(settings) = entity.get::<XrSettings>().filter(|s| s.enabled) {
            if found.is_some() {
                return Err(invalid(
                    "At most one entity may have an enabled engine.XrSettings",
                ));
            }
            settings.validate()?;
            found = Some((entity.id(), *settings));
        }
    }
    Ok(found)
}

/// Honest XR availability published by the host; mirrors `engine_xr::XrStatus`.
#[derive(Resource, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct XrStatusReport {
    /// Stable snake_case state, for example `runtime_not_found`, `no_headset`,
    /// `session_running`. See docs/xr.md for the full list.
    pub state: String,
    /// Precise human-readable reason (bounded to [`MAX_STATUS_REASON`] chars).
    pub reason: String,
    /// Runtime name and version once known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
}
impl XrStatusReport {
    /// A report, with `reason` cut to [`MAX_STATUS_REASON`] characters.
    #[must_use]
    pub fn new(
        state: impl Into<String>,
        reason: impl Into<String>,
        runtime: Option<String>,
    ) -> Self {
        Self {
            state: state.into(),
            reason: reason.into().chars().take(MAX_STATUS_REASON).collect(),
            runtime,
        }
    }
}
/// Publish the host's latest status for snapshots and gameplay.
pub fn publish_status(world: &mut World, report: XrStatusReport) {
    world.insert_resource(XrStatusReport::new(
        report.state,
        report.reason,
        report.runtime,
    ));
}
/// The host-published status; without a host, `not_attached` when the project
/// enables XR, else `None`.
pub fn status(world: &World) -> Option<XrStatusReport> {
    if let Some(report) = world.get_resource::<XrStatusReport>() {
        return Some(report.clone());
    }
    match active_settings(world) {
        Ok(Some(_)) => Some(XrStatusReport::new(
            "not_attached",
            "engine.XrSettings is enabled but no XR host (engine-xr session) is attached to this runtime",
            None,
        )),
        Ok(None) => None,
        Err(error) => Some(XrStatusReport::new(
            "settings_invalid",
            error.to_string(),
            None,
        )),
    }
}

/// Pose in the tracking space: metres and a unit quaternion `[x, y, z, w]`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct XrPose {
    /// Position in metres.
    pub position: [f32; 3],
    /// Rotation, `[x, y, z, w]`.
    pub orientation: [f32; 4],
    /// False when the runtime could not locate the pose this frame.
    pub tracked: bool,
}
impl Default for XrPose {
    fn default() -> Self {
        Self {
            position: [0.0; 3],
            orientation: [0.0, 0.0, 0.0, 1.0],
            tracked: false,
        }
    }
}
/// Tracked poses of one hand's controller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct XrHandPose {
    /// Where the controller is held (attach held objects here).
    pub grip: XrPose,
    /// Pointing ray origin and direction (-Z) for UI and aiming.
    pub aim: XrPose,
}
/// Latest XR frame data, updated by the host before gameplay callbacks.
#[derive(Resource, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct XrTracking {
    /// The headset.
    pub head: XrPose,
    /// The left controller.
    pub left: XrHandPose,
    /// The right controller.
    pub right: XrHandPose,
    /// Runtime-predicted display time of the frame (OpenXR `XrTime`, ns).
    pub predicted_display_time_ns: i64,
    /// Frames published since the session started.
    pub frame: u64,
}

/// One hand's controller controls, already mapped from the runtime's
/// interaction profile. Analog values are in `[0,1]` (trigger/grip) or `[-1,1]`
/// (thumbstick); unbound controls stay neutral.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct XrHandControls {
    /// Index trigger.
    pub trigger: f32,
    /// Grip squeeze.
    pub grip: f32,
    /// Thumbstick x and y.
    pub thumbstick: [f32; 2],
    /// The thumbstick is pressed in.
    pub thumbstick_click: bool,
    /// Primary face button.
    pub primary: bool,
    /// Secondary face button.
    pub secondary: bool,
    /// Menu button.
    pub menu: bool,
}
/// Both hands' controls plus whether the XR session is delivering input.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct XrControllerState {
    /// False before the session is focused or after it ends.
    pub connected: bool,
    /// The left controller.
    pub left: XrHandControls,
    /// The right controller.
    pub right: XrHandControls,
}
impl XrControllerState {
    /// The input-device sample of this state (controls named `<Hand><Control>`).
    ///
    /// # Errors
    ///
    /// `input.sample.invalid` for a non-finite analog value of a connected controller.
    pub fn to_sample(&self) -> Result<DeviceSample> {
        if !self.connected {
            return Ok(DeviceSample::disconnected());
        }
        let mut sample = DeviceSample::connected();
        let button = |pressed: bool| if pressed { 1.0 } else { 0.0 };
        for (hand, controls) in [("Left", &self.left), ("Right", &self.right)] {
            sample.set(format!("{hand}Trigger"), controls.trigger)?;
            sample.set(format!("{hand}Grip"), controls.grip)?;
            sample.set(format!("{hand}ThumbstickX"), controls.thumbstick[0])?;
            sample.set(format!("{hand}ThumbstickY"), controls.thumbstick[1])?;
            sample.set(
                format!("{hand}ThumbstickClick"),
                button(controls.thumbstick_click),
            )?;
            sample.set(format!("{hand}Primary"), button(controls.primary))?;
            sample.set(format!("{hand}Secondary"), button(controls.secondary))?;
            sample.set(format!("{hand}Menu"), button(controls.menu))?;
        }
        Ok(sample)
    }
}
/// Shared handle the XR host writes and [`XrInputSource`] reads.
#[derive(Clone, Default)]
pub struct XrInputFeed(Arc<Mutex<XrControllerState>>);
impl XrInputFeed {
    /// Replace the state the next poll reads.
    pub fn set(&self, state: XrControllerState) {
        *self.0.lock().unwrap_or_else(|poison| poison.into_inner()) = state;
    }
    /// The latest state.
    pub fn get(&self) -> XrControllerState {
        *self.0.lock().unwrap_or_else(|poison| poison.into_inner())
    }
}
/// Input source with ID [`crate::input::XR_DEVICE_ID`]; register it with
/// [`crate::input::register_input_source`] so `XR:` binding tokens resolve.
pub struct XrInputSource {
    feed: XrInputFeed,
    descriptor: DeviceDescriptor,
}
impl XrInputSource {
    /// A source that reads `feed`, with the deadzones of `settings`.
    #[must_use]
    pub fn new(feed: XrInputFeed, settings: &XrSettings) -> Self {
        Self {
            feed,
            descriptor: xr_device_descriptor(
                settings.trigger_deadzone,
                settings.thumbstick_deadzone,
            ),
        }
    }
}
impl InputSource for XrInputSource {
    fn descriptor(&self) -> DeviceDescriptor {
        self.descriptor.clone()
    }
    fn poll(&mut self) -> Result<DeviceSample> {
        self.feed.get().to_sample()
    }
}

/// Which controller(s) a haptic request addresses.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XrHapticTarget {
    /// The left controller.
    Left,
    /// The right controller.
    Right,
    /// Both controllers.
    #[default]
    Both,
}
/// A haptic request; unset fields take the active `XrSettings.haptics` values.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct XrHapticRequest {
    /// The controllers to vibrate; both when absent.
    pub target: XrHapticTarget,
    /// Strength in `[0, 1]`.
    pub amplitude: Option<f32>,
    /// Duration in milliseconds, at most 10,000.
    pub duration_ms: Option<f32>,
    /// Frequency in Hz, at most 1000.
    pub frequency_hz: Option<f32>,
}
impl XrHapticRequest {
    fn validate(&self) -> Result<()> {
        let ok = |value: Option<f32>, max: f32| value.is_none_or(|v| within(v, 0.0, max));
        if ok(self.amplitude, 1.0)
            && ok(self.duration_ms, 10_000.0)
            && ok(self.frequency_hz, 1000.0)
        {
            Ok(())
        } else {
            Err(Error::new(
                "xr.haptic.invalid",
                "Haptic amplitude must be in [0,1], duration_ms in [0,10000] and frequency_hz in [0,1000]",
            ))
        }
    }
}
/// One controller's resolved vibration, ready for `engine_xr::XrSession::apply_haptic`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct XrHapticPulse {
    /// `XrHapticTarget::Left` or `XrHapticTarget::Right`.
    pub hand: XrHapticTarget,
    /// Strength in `[0, 1]`.
    pub amplitude: f32,
    /// Duration in milliseconds.
    pub duration_ms: f32,
    /// Frequency in Hz.
    pub frequency_hz: f32,
}
#[derive(Resource, Default)]
struct XrHapticQueue(VecDeque<XrHapticRequest>);

/// Queue a vibration for the XR host (command API for native gameplay code).
///
/// # Errors
///
/// `xr.haptic.invalid` for a value out of range and `xr.haptic.limit` when
/// [`MAX_QUEUED_HAPTICS`] requests are already queued.
pub fn request_haptic(world: &mut World, request: XrHapticRequest) -> Result<()> {
    request.validate()?;
    let mut queue = world.get_resource_or_insert_with(XrHapticQueue::default);
    if queue.0.len() >= MAX_QUEUED_HAPTICS {
        return Err(Error::new(
            "xr.haptic.limit",
            "At most 64 undrained haptic requests may be queued",
        ));
    }
    queue.0.push_back(request);
    Ok(())
}
/// `engine.xr.haptic` event handler: the payload is an [`XrHapticRequest`]
/// (`{}` or `null` pulses both controllers with the authored defaults).
fn haptic_event(world: &mut World, _: Entity, event: &EngineEvent) -> Result<()> {
    let request = if event.payload.is_null() {
        XrHapticRequest::default()
    } else {
        serde_json::from_value(event.payload.clone())
            .map_err(|e| Error::new("xr.haptic.invalid", e.to_string()))?
    };
    request_haptic(world, request)
}
/// Drain queued requests into per-controller pulses using the active settings'
/// defaults. Without enabled settings the authored defaults are the
/// [`XrHapticDefaults::default`] values; disabled haptics drop the queue.
pub fn drain_haptics(world: &mut World) -> Vec<XrHapticPulse> {
    let requests: Vec<_> = world
        .get_resource_mut::<XrHapticQueue>()
        .map(|mut queue| queue.0.drain(..).collect())
        .unwrap_or_default();
    let defaults = active_settings(world)
        .ok()
        .flatten()
        .map_or_else(XrHapticDefaults::default, |(_, s)| s.haptics);
    if !defaults.enabled {
        return Vec::new();
    }
    let mut pulses = Vec::new();
    for request in requests {
        let hands: &[XrHapticTarget] = match request.target {
            XrHapticTarget::Both => &[XrHapticTarget::Left, XrHapticTarget::Right],
            XrHapticTarget::Left => &[XrHapticTarget::Left],
            XrHapticTarget::Right => &[XrHapticTarget::Right],
        };
        for hand in hands {
            pulses.push(XrHapticPulse {
                hand: *hand,
                amplitude: request.amplitude.unwrap_or(defaults.amplitude),
                duration_ms: request.duration_ms.unwrap_or(defaults.duration_ms),
                frequency_hz: request.frequency_hz.unwrap_or(defaults.frequency_hz),
            });
        }
    }
    pulses
}
