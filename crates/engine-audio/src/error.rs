//! Typed failures for the audio crate.

/// Failure returned by every fallible audio operation.
///
/// Every variant carries a stable machine-readable `code` (for example
/// `"audio.play.invalid"`) and a human-readable `message`; the display form is
/// `"<code>: <message>"`. The variant names the failure family, so callers can match on
/// it without listing codes, and [`code`](Self::code) identifies the exact failure.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum AudioError {
    /// A value or input is outside its documented domain. Also the family of codes not
    /// listed under another variant.
    #[error("{code}: {message}")]
    Invalid {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// The input is well formed but this build cannot play it.
    #[error("{code}: {message}")]
    Unsupported {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// A file could not be opened or read.
    #[error("{code}: {message}")]
    Io {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// A resource bound is exceeded or an identifier space is exhausted.
    #[error("{code}: {message}")]
    Limit {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// The native output device is missing or has failed.
    #[error("{code}: {message}")]
    Device {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// Decoding failed, or the decoded stream is damaged or inconsistent.
    #[error("{code}: {message}")]
    Decode {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// The operation was cancelled by the caller.
    #[error("{code}: {message}")]
    Cancelled {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// The producer generation was replaced by a seek or reset.
    #[error("{code}: {message}")]
    Stale {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// Playback or production has stopped.
    #[error("{code}: {message}")]
    Stopped {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// The named source or stream does not exist.
    #[error("{code}: {message}")]
    NotFound {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
    /// The operation is not allowed in the current state, or shared state or a worker
    /// thread failed.
    #[error("{code}: {message}")]
    State {
        /// Stable failure code.
        code: &'static str,
        /// Human-readable detail.
        message: String,
    },
}

impl AudioError {
    /// Builds a failure from a stable code, choosing the variant from the code.
    /// Producers that feed a [`StreamWriter`](crate::StreamWriter) use it with their own
    /// codes.
    #[must_use]
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        let message = message.into();
        match code {
            "audio.wav.unsupported" | "audio.decode.unsupported" => {
                Self::Unsupported { code, message }
            }
            "audio.file.unreadable" | "audio.decode.io" => Self::Io { code, message },
            "audio.file.size"
            | "audio.decode.file_limit"
            | "audio.decode.duration_limit"
            | "audio.decode.packet_limit"
            | "audio.resident.limit"
            | "audio.resident.memory"
            | "audio.voice.limit"
            | "audio.observer.limit"
            | "audio.source.limit"
            | "audio.source.duration"
            | "audio.graph.block_limit"
            | "audio.graph.delay_limit"
            | "audio.handle.exhausted"
            | "audio.stream.generation" => Self::Limit { code, message },
            "audio.device.unavailable" | "audio.device.failed" => Self::Device { code, message },
            "audio.decode.changed"
            | "audio.decode.invalid"
            | "audio.decode.format"
            | "audio.decode.truncated"
            | "audio.decode.pcm"
            | "video.decode" => Self::Decode { code, message },
            "audio.decode.cancelled" => Self::Cancelled { code, message },
            "audio.stream.stale" => Self::Stale { code, message },
            "audio.stream.stopped" | "audio.stream.closed" | "audio.graph.stopped" => {
                Self::Stopped { code, message }
            }
            "audio.source.missing" | "audio.stream.unknown" => Self::NotFound { code, message },
            "audio.state.poisoned"
            | "audio.stream.poisoned"
            | "audio.decode.worker"
            | "audio.graph.worker"
            | "audio.graph.state"
            | "audio.graph.finished"
            | "audio.graph.failed"
            | "audio.not_initialized"
            | "audio.mix.device_active"
            | "audio.acoustic.publisher_taken"
            | "audio.source.queue"
            | "audio.source.seek" => Self::State { code, message },
            _ => Self::Invalid { code, message },
        }
    }

    /// The stable machine-readable code.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        self.parts().0
    }

    /// The human-readable detail, without the code prefix.
    #[must_use]
    pub fn message(&self) -> &str {
        self.parts().1
    }

    const fn parts(&self) -> (&'static str, &String) {
        match self {
            Self::Invalid { code, message }
            | Self::Unsupported { code, message }
            | Self::Io { code, message }
            | Self::Limit { code, message }
            | Self::Device { code, message }
            | Self::Decode { code, message }
            | Self::Cancelled { code, message }
            | Self::Stale { code, message }
            | Self::Stopped { code, message }
            | Self::NotFound { code, message }
            | Self::State { code, message } => (code, message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type IsFamily = fn(&AudioError) -> bool;

    #[test]
    fn code_selects_the_family_and_survives_display() {
        let cases: [(&str, IsFamily); 12] = [
            ("audio.play.invalid", |e| {
                matches!(e, AudioError::Invalid { .. })
            }),
            ("audio.wav.unsupported", |e| {
                matches!(e, AudioError::Unsupported { .. })
            }),
            ("audio.decode.io", |e| matches!(e, AudioError::Io { .. })),
            ("audio.voice.limit", |e| {
                matches!(e, AudioError::Limit { .. })
            }),
            ("audio.device.failed", |e| {
                matches!(e, AudioError::Device { .. })
            }),
            ("video.decode", |e| matches!(e, AudioError::Decode { .. })),
            ("audio.decode.invalid", |e| {
                matches!(e, AudioError::Decode { .. })
            }),
            ("audio.decode.cancelled", |e| {
                matches!(e, AudioError::Cancelled { .. })
            }),
            ("audio.stream.stale", |e| {
                matches!(e, AudioError::Stale { .. })
            }),
            ("audio.graph.stopped", |e| {
                matches!(e, AudioError::Stopped { .. })
            }),
            ("audio.source.missing", |e| {
                matches!(e, AudioError::NotFound { .. })
            }),
            ("audio.graph.worker", |e| {
                matches!(e, AudioError::State { .. })
            }),
        ];
        for (code, is_family) in cases {
            let error = AudioError::new(code, "detail");
            assert!(is_family(&error), "{code}");
            assert_eq!(error.code(), code);
            assert_eq!(error.message(), "detail");
            assert_eq!(error.to_string(), format!("{code}: detail"));
        }
    }
}
