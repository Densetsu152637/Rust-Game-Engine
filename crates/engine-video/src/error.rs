//! The crate's error type and result alias.
//!
//! `Display` prints the same message the former string error carried.

use std::io;

/// The result of this crate's fallible functions.
pub type Result<T, E = VideoError> = std::result::Result<T, E>;

/// Failure returned by every fallible video operation.
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum VideoError {
    /// The caller's request cannot be served: a seek outside the duration, missing
    /// audio output or a network path.
    #[error("{0}")]
    InvalidRequest(&'static str),
    /// The path is not a regular file (or stopped being one before a seek), or is not
    /// supported media.
    #[error("{0}")]
    InvalidMedia(String),
    /// The media exceeds a size or duration bound, or probing it exceeded its time
    /// limit.
    #[error("{0}")]
    Limit(&'static str),
    /// A configured FFmpeg tool could not be started.
    #[error("Cannot start configured {tool}: {message}")]
    Spawn {
        /// Tool name, `ffmpeg` or `ffprobe`.
        tool: &'static str,
        /// Kind of the underlying I/O error.
        kind: io::ErrorKind,
        /// Text of the underlying I/O error.
        message: String,
    },
    /// An I/O operation failed.
    #[error("{message}")]
    Io {
        /// Kind of the underlying I/O error.
        kind: io::ErrorKind,
        /// Text of the underlying I/O error.
        message: String,
    },
    /// The audio stream of the media failed.
    #[error("{0}")]
    Audio(engine_audio::AudioError),
    /// Decoding or playback failed after the media was accepted.
    #[error("{0}")]
    Playback(String),
}

impl From<io::Error> for VideoError {
    fn from(e: io::Error) -> Self {
        Self::Io {
            kind: e.kind(),
            message: e.to_string(),
        }
    }
}

impl From<engine_audio::AudioError> for VideoError {
    fn from(e: engine_audio::AudioError) -> Self {
        Self::Audio(e)
    }
}
