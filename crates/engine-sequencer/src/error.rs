//! The crate's error type, its result alias and the crate-private `ensure!` helper.

/// The result of this crate's fallible functions.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// A sequencer failure. `Display` prints the message, which names the failed check.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// An input failed validation: a timeline document, sample time, seek position,
    /// speed or time step out of range or inconsistent.
    #[error("{0}")]
    Invalid(&'static str),
    /// A signed time step or cycle counter overflowed.
    #[error("{0}")]
    Overflow(&'static str),
    /// One advance would wrap or emit more than its bound allows.
    #[error("{0}")]
    Capacity(&'static str),
    /// Compiling or sampling the underlying animation clip failed.
    #[error(transparent)]
    Animation(#[from] engine_animation::Error),
}

/// Returns `Err(Error::<Variant>(message))` from the enclosing function unless `cond`
/// holds. The variant defaults to [`Error::Invalid`].
macro_rules! ensure {
    ($cond:expr, $variant:ident, $message:literal) => {
        let holds: bool = $cond;
        if !holds {
            return Err($crate::Error::$variant($message));
        }
    };
    ($cond:expr, $message:literal) => {
        $crate::error::ensure!($cond, Invalid, $message)
    };
}
pub(crate) use ensure;
