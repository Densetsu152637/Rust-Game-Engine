//! Error constructors shared by the networking document and runtime files.
use crate::Error;

/// A `network.runtime.invalid` error.
#[doc(hidden)]
pub fn error(message: impl Into<String>) -> Error {
    Error::new("network.runtime.invalid", message)
}
/// A `network.transport` error.
#[doc(hidden)]
pub fn transport(error: engine_network::Error) -> Error {
    Error::new("network.transport", error.to_string())
}
/// A `network.voice` error.
#[doc(hidden)]
pub fn voice_error(error: engine_net_voice::VoiceError) -> Error {
    Error::new("network.voice", error.to_string())
}
