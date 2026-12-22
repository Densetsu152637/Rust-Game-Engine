//! The crate's error type, its result alias and the crate-private `ensure!` helper.

/// The result of this crate's fallible functions.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error from configuring, installing, registering or preparing the physics render
/// features.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A [`PhysicsRenderConfig`](crate::PhysicsRenderConfig) value is out of range.
    #[error("{field} must be {expected}")]
    InvalidConfig {
        /// The rejected field, such as `fluid.max_speed`.
        field: &'static str,
        /// The accepted range.
        expected: String,
    },
    /// The render pipeline rejected a registration or a shader.
    #[error(transparent)]
    Pipeline(#[from] engine_render_pipeline::Error),
}

/// Returns [`Error::InvalidConfig`] naming `$field` unless `$condition` holds.
macro_rules! ensure {
    ($condition:expr, $field:expr, $($expected:tt)+) => {
        if !$condition {
            return Err($crate::Error::InvalidConfig {
                field: $field,
                expected: format_args!($($expected)+).to_string(),
            });
        }
    };
}
pub(crate) use ensure;
