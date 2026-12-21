//! Typed failures of registry and parameter operations.
//!
//! Graph-level problems (parsing, validation, editing and running) are reported as precise
//! [`Diagnostic`](crate::Diagnostic) values with stable codes instead, because callers such as
//! the MCP tools forward those codes; [`PcgError`] covers the API calls that are not about one
//! graph.

/// Failure of [`Registry::register`](crate::Registry::register) or
/// [`ParamSpec::check`](crate::ParamSpec::check).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PcgError {
    /// The node kind name is empty or longer than 64 bytes.
    #[error("node kind `{kind}` must be 1..=64 bytes long")]
    InvalidKind {
        /// The rejected kind name.
        kind: String,
    },
    /// A node kind with this name is already registered.
    #[error("node kind `{kind}` is already registered")]
    DuplicateKind {
        /// The kind name that is already taken.
        kind: String,
    },
    /// Two inputs, or two outputs, of one definition share a port name.
    #[error("node kind `{kind}` declares port `{port}` twice")]
    DuplicatePort {
        /// The kind being registered.
        kind: String,
        /// The repeated port name.
        port: String,
    },
    /// A declared parameter default does not satisfy its own type and range.
    #[error("default of `{param}` in node kind `{kind}` is invalid: {reason}")]
    InvalidDefault {
        /// The kind being registered.
        kind: String,
        /// The parameter whose default is rejected.
        param: String,
        /// Why the default fails [`ParamSpec::check`](crate::ParamSpec::check).
        reason: String,
    },
    /// A parameter value has the wrong type or lies outside the declared range.
    #[error("{reason}")]
    InvalidParam {
        /// Human-readable reason, for example `12 is outside 0..=10`.
        reason: String,
    },
}

impl PcgError {
    pub(crate) fn param(reason: impl Into<String>) -> Self {
        Self::InvalidParam {
            reason: reason.into(),
        }
    }
}
