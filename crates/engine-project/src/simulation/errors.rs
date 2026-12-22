//! Error constructors shared by the simulation document and runtime files.
use crate::Error;

pub(super) fn invalid(message: impl Into<String>) -> Error {
    Error::new("simulation.invalid", message)
}
pub(super) fn mapped(error: impl std::fmt::Display) -> Error {
    invalid(error.to_string())
}
