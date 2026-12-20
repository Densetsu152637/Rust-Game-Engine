//! The crate's error type, its result alias and the crate-private `ensure!` helper.

/// The result of this crate's fallible functions.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An animation failure. `Display` prints the message, which names the failed check.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// An input failed validation: a pose, clip, track, skeleton, blend space, IK chain,
    /// retarget map, graph parameter or time step out of range or inconsistent.
    #[error("{0}")]
    Invalid(String),
    /// An asset or binding the operation needs is absent, such as a clip, a retarget
    /// source rig or the skeleton of an IK graph.
    #[error("{0}")]
    Missing(String),
    /// A computed matrix, pose, clock or translation became non-finite.
    #[error("{0}")]
    Overflow(String),
    /// A bounded output, such as the events of one update, exceeded its capacity.
    #[error("{0}")]
    Capacity(String),
}

/// Returns `Err(Error::<Variant>(message))` from the enclosing function unless `cond`
/// holds. The variant defaults to [`Error::Invalid`]; the message takes `format!` syntax.
macro_rules! ensure {
    ($cond:expr, $variant:ident, $($message:tt)+) => {
        let holds: bool = $cond;
        if !holds {
            return Err($crate::Error::$variant(::std::fmt::format(::std::format_args!(
                $($message)+
            ))));
        }
    };
    ($cond:expr, $($message:tt)+) => {
        $crate::error::ensure!($cond, Invalid, $($message)+)
    };
}
pub(crate) use ensure;
