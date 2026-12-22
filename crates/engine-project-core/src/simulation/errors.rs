//! Error constructors shared by the simulation document and runtime files.
use crate::Error;

/// A `simulation.invalid` error.
#[doc(hidden)]
pub fn invalid(message: impl Into<String>) -> Error {
    Error::new("simulation.invalid", message)
}
/// A `simulation.invalid` error with `error`'s message.
#[doc(hidden)]
pub fn mapped(error: impl std::fmt::Display) -> Error {
    invalid(error.to_string())
}
