//! Error constructors shared by the networking document and runtime files.
use crate::Error;

#[doc(hidden)]
pub fn error(message: impl Into<String>) -> Error {
    Error::new("network.runtime.invalid", message)
}
#[doc(hidden)]
pub fn transport(error: engine_network::Error) -> Error {
    Error::new("network.transport", error.to_string())
}
#[doc(hidden)]
pub fn voice_error(error: engine_net_voice::VoiceError) -> Error {
    Error::new("network.voice", error.to_string())
}
