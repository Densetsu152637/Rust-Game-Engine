//! Owner-thread audio switching for the windowed runner.

use bevy_ecs::prelude::Resource;
use engine_audio::{AudioEngine, AudioError, AudioOutput};
use std::time::{Duration, Instant};

/// Windowed game resource. Read the result of a request after the next redraw.
#[derive(Default, Resource)]
pub struct OutputSelection {
    pending: Option<Option<AudioOutput>>,
    selected: Option<AudioOutput>,
    error: Option<AudioError>,
    retry: Option<Instant>,
}

impl OutputSelection {
    /// Queue the latest selection from [`crate::output_devices`], or `None` for the default.
    pub fn select(&mut self, output: Option<AudioOutput>) {
        self.pending = Some(output);
    }

    /// Last successfully selected device, or `None` for the system default.
    pub fn selected(&self) -> Option<&AudioOutput> {
        self.selected.as_ref()
    }

    /// Last switch or recovery error, cleared on a successful open.
    pub fn error(&self) -> Option<&AudioError> {
        self.error.as_ref()
    }

    /// Service queued requests and retry a missing default at most once per second.
    pub(crate) fn service(&mut self, audio: &mut AudioEngine) -> engine_audio::Result<()> {
        if let Some(request) = self.pending.take() {
            self.error = audio.select_output(request.as_ref()).err();
            if self.error.is_none() {
                self.selected = request;
                self.retry = None;
            }
        }
        let Some(error) = audio.device_error() else {
            return Ok(());
        };
        if error.code() != "audio.device.unavailable" {
            return Err(error);
        }
        if self.retry.is_some_and(|deadline| Instant::now() < deadline) {
            return Ok(());
        }
        match audio.recover_output() {
            Ok(true) => *self = Self::default(),
            Ok(false) => return Err(error),
            Err(failure) => {
                self.error = Some(failure);
                self.retry = Some(Instant::now() + Duration::from_secs(1));
            }
        }
        Ok(())
    }
}
