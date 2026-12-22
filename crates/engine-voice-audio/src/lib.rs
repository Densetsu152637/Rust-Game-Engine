//! Explicit microphone capture, Opus transport and ordinary PCM stream playback.
//! All session methods except the CPAL callback run on the caller's thread.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod capture;
mod codec;
mod error;
mod playback;

pub use capture::{CaptureSession, CaptureStats};
pub use codec::{FRAME_SAMPLES, OpusCodec, SAMPLE_RATE};
pub use error::{BridgeError, Result};
pub use playback::{PlaybackStats, VoicePlayback};

/// Maximum Opus payload that fits the smallest supported positioned downlink.
/// The version-1 downlink header occupies at most 34 bytes.
///
/// # Errors
///
/// [`BridgeError::Invalid`] when the budget does not exceed the header.
pub fn payload_cap(endpoint_unreliable_payload: usize) -> Result<usize> {
    endpoint_unreliable_payload
        .checked_sub(34)
        .map(|n| n.min(1000))
        .filter(|n| *n > 0)
        .ok_or(BridgeError::Invalid(
            "endpoint voice payload budget is too small",
        ))
}
