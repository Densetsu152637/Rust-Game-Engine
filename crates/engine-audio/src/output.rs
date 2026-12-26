//! Ownership and handoff of native playback streams.

use crate::{AudioConfig, AudioControl, AudioEngine, AudioError, Result, device};
use cpal::traits::{DeviceTrait, HostTrait};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};

/// An output returned by [`output_devices`]. Keep the whole value to select it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioOutput {
    pub(super) id: cpal::DeviceId,
    name: String,
}

impl AudioOutput {
    /// Human-readable label. Multiple outputs can have the same name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Platform-qualified identifier for comparing entries between scans.
    pub fn id(&self) -> String {
        self.id.to_string()
    }
}

/// Enumerates outputs on the native host. Selecting one checks stereo rate support.
///
/// # Errors
///
/// Returns `audio.device.unavailable` if the host cannot list or identify devices.
pub fn output_devices() -> Result<Vec<AudioOutput>> {
    cpal::default_host()
        .output_devices()
        .map_err(device::unavailable)?
        .map(|device| {
            let id = device.id().map_err(device::unavailable)?;
            let name = device
                .description()
                .map_or_else(|_| id.to_string(), |info| info.name().to_owned());
            Ok(AudioOutput { id, name })
        })
        .collect()
}

const STARTING: u8 = 0;
const ACTIVE: u8 = 1;
const LOST: u8 = 2;
const RETIRED: u8 = 3;

// Writes and callback checks are serialized by the mixer lock. The owner can
// also observe removal without touching the callback's mixer state.
#[derive(Default)]
pub(super) struct StreamState(AtomicU8);

impl StreamState {
    pub(super) fn active(&self) -> bool {
        self.0.load(Ordering::Acquire) == ACTIVE
    }

    /// Decide under the mixer lock whether to fail the shared mixer.
    pub(super) fn fatal(&self, kind: cpal::ErrorKind) -> bool {
        if kind == cpal::ErrorKind::DeviceChanged {
            // CPAL has already rerouted this stream to the new default.
            return false;
        }
        // WASAPI invalidates a default stream when another default takes its place.
        let lost = matches!(
            kind,
            cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated
        );
        match self.0.load(Ordering::Relaxed) {
            ACTIVE if !lost => return true,
            STARTING | ACTIVE => self.0.store(LOST, Ordering::Release),
            _ => {}
        }
        false
    }
}

pub(super) struct Route<S> {
    _stream: S,
    state: Arc<StreamState>,
    output: Option<AudioOutput>,
}

impl<S> Route<S> {
    pub(super) fn active(&self) -> bool {
        self.state.active()
    }

    fn recover(
        live: &mut Option<Self>,
        control: &AudioControl,
        open: impl FnOnce(Option<&AudioOutput>, Arc<StreamState>) -> Result<S>,
    ) -> Result<bool> {
        if live.as_ref().is_none_or(Self::active) {
            return Ok(false);
        }
        Self::replace(live, control, None, open)?;
        Ok(true)
    }

    fn replace(
        live: &mut Option<Self>,
        control: &AudioControl,
        output: Option<&AudioOutput>,
        open: impl FnOnce(Option<&AudioOutput>, Arc<StreamState>) -> Result<S>,
    ) -> Result<()> {
        if live.as_ref().is_some_and(|route| {
            route.active() && route.output.as_ref().map(|o| &o.id) == output.map(|o| &o.id)
        }) {
            return Ok(());
        }
        // Start muted. A failed candidate never consumes samples or stops the old stream.
        let state = Arc::new(StreamState(AtomicU8::new(STARTING)));
        let stream = open(output, state.clone())?;
        {
            let mixer = control.lock()?;
            mixer.ready()?;
            if state.0.load(Ordering::Relaxed) != STARTING {
                return Err(device::unavailable("Output failed during startup"));
            }
            if let Some(old) = live {
                old.state.0.store(RETIRED, Ordering::Release);
            }
            state.0.store(ACTIVE, Ordering::Release);
        }
        // A stream destructor can wait for callbacks. Never hold the mixer lock here.
        *live = Some(Self {
            _stream: stream,
            state,
            output: output.cloned(),
        });
        Ok(())
    }
}

impl AudioEngine {
    /// Open a selected output, or the system default for `None`.
    ///
    /// # Errors
    ///
    /// Returns an invalid configuration, unavailable device or mixer failure.
    pub fn device_on(config: AudioConfig, output: Option<&AudioOutput>) -> Result<Self> {
        let mut engine = Self::offline(config)?;
        engine.control.lock()?.realtime = true;
        engine.route_to(output)?;
        Ok(engine)
    }

    /// Selected output, or `None` for system default or offline playback.
    pub fn selected_output(&self) -> Option<&AudioOutput> {
        self.stream.as_ref()?.output.as_ref()
    }

    /// Switch live output, retaining voices and controls. `None` selects the default.
    ///
    /// # Errors
    ///
    /// Rejects offline or stopped engines, mixer failures and failed device opens.
    /// An unsuccessful open preserves the previous stream.
    pub fn select_output(&mut self, output: Option<&AudioOutput>) -> Result<()> {
        if self.stream.is_none() {
            return Err(device::unavailable("No live output to switch"));
        }
        self.control.lock()?.ready()?;
        self.route_to(output)
    }

    fn route_to(&mut self, output: Option<&AudioOutput>) -> Result<()> {
        Route::replace(&mut self.stream, &self.control, output, |target, state| {
            device::open(&self.control, self.device_frames.clone(), target, state)
        })
    }

    pub(super) fn removal_error(&self) -> Option<AudioError> {
        self.stream
            .as_ref()
            .filter(|route| !route.active())
            .map(|_| device::unavailable("Audio output was removed"))
    }

    /// Poll on the owner thread. Returns true after reopening a lost output on the default.
    ///
    /// # Errors
    ///
    /// Returns the open error if no default works. Poll again after a device connects.
    pub fn recover_output(&mut self) -> Result<bool> {
        Route::recover(&mut self.stream, &self.control, |target, state| {
            device::open(&self.control, self.device_frames.clone(), target, state)
        })
    }
}

#[cfg(test)]
mod tests;
