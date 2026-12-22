//! The crate's error type and result alias.

/// The result of this crate's fallible functions.
pub type Result<T, E = BridgeError> = std::result::Result<T, E>;

/// Failure of the microphone, codec, transport or playback side of the bridge.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BridgeError {
    /// The voice transport or codec rejected a packet, frame or configuration.
    #[error("{0}")]
    Voice(engine_net_voice::VoiceError),
    /// The engine audio stream failed.
    #[error("{0}")]
    Audio(engine_audio::AudioError),
    /// The native input device is missing or has failed.
    #[error("voice input device: {0}")]
    Device(String),
    /// A caller-supplied value is outside its bounds, or internal state is unusable.
    #[error("{0}")]
    Invalid(&'static str),
}

impl From<engine_net_voice::VoiceError> for BridgeError {
    fn from(value: engine_net_voice::VoiceError) -> Self {
        Self::Voice(value)
    }
}

impl From<engine_audio::AudioError> for BridgeError {
    fn from(value: engine_audio::AudioError) -> Self {
        Self::Audio(value)
    }
}
