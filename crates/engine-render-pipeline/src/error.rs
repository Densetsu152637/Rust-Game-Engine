//! The crate's error type, its result alias and the crate-private helpers that build it.
//!
//! Pipeline functions return [`Result`], whose [`Error`] is a `thiserror` enum. Render
//! features and host hooks are other crates' code with their own failure modes, so the
//! [`PipelineFeature`](crate::PipelineFeature) and [`HostStages`](crate::HostStages)
//! methods return [`BoxResult`]: `?` converts any `std::error::Error + Send + Sync` value
//! (this crate's [`Error`], another crate's error enum or its catch-all error type) into it. The
//! pipeline wraps a failed feature or hook in [`Error::Context`], naming it.

use std::{error::Error as StdError, fmt};

/// A boxed error from code outside this crate: a render feature, a host hook or a
/// dependency such as `engine-render-wgpu`.
pub type BoxError = Box<dyn StdError + Send + Sync + 'static>;

/// The result of this crate's functions.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// The result of [`PipelineFeature`](crate::PipelineFeature) and
/// [`HostStages`](crate::HostStages) methods.
pub type BoxResult<T> = std::result::Result<T, BoxError>;

/// An error from the render pipeline.
///
/// `Display` prints the outermost message. The alternate form (`{:#}`) appends the
/// source chain separated by `": "`.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An input or the pipeline's state failed a precondition (a size, count, name,
    /// stage or configuration out of range).
    #[error("{0}")]
    Invalid(String),
    /// A value or resource the operation needs is absent (not prepared, not rendered
    /// this frame, not registered).
    #[error("{0}")]
    Missing(String),
    /// A size or count computation overflowed.
    #[error("{0} overflow")]
    Overflow(&'static str),
    /// A lock guarding shared pipeline state was poisoned by a panicking thread.
    #[error("{0} lock poisoned")]
    Poisoned(&'static str),
    /// WGSL source failed to parse or validate.
    #[error("invalid WGSL: {0}")]
    Wgsl(String),
    /// A GPU error scope captured a validation error.
    #[error("GPU validation: {0}")]
    Validation(String),
    /// Reading a mapped GPU readback buffer failed.
    #[error("reading {what}: {error:?}")]
    Readback {
        /// What was read back, such as "the HDR readback".
        what: &'static str,
        /// The map failure (formatted into the message, not a source).
        error: wgpu::MapRangeError,
    },
    /// A failure with a message describing what was being done.
    #[error(fmt = fmt_context)]
    Context {
        /// What was being done when `source` failed.
        message: String,
        /// The underlying failure.
        source: BoxError,
    },
    /// A failure from a dependency, a render feature or a host hook, passed through
    /// unchanged.
    #[error(transparent)]
    External(#[from] BoxError),
}

impl Error {
    /// Wraps a dependency's error (for example one from `engine-render-wgpu`)
    /// without adding a message.
    pub fn external(error: impl Into<BoxError>) -> Self {
        Self::External(error.into())
    }
}

/// Writes a context layer: the message, then the source chain in the alternate form.
fn fmt_context(message: &str, source: &BoxError, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(message)?;
    if f.alternate() {
        let mut next: Option<&(dyn StdError + 'static)> = Some(source.as_ref());
        while let Some(error) = next {
            write!(f, ": {error}")?;
            next = error.source();
        }
    }
    Ok(())
}

/// Adds a message to a failed `Result` or a `None`.
pub(crate) trait Context<T> {
    /// Wraps the failure in [`Error::Context`] (a `None` becomes [`Error::Missing`]).
    fn context<C: fmt::Display>(self, message: C) -> Result<T>;

    /// Like [`Context::context`], building the message only on failure.
    fn with_context<C: fmt::Display, F: FnOnce() -> C>(self, message: F) -> Result<T>;
}

impl<T, E: Into<BoxError>> Context<T> for std::result::Result<T, E> {
    fn context<C: fmt::Display>(self, message: C) -> Result<T> {
        self.map_err(|source| Error::Context {
            message: message.to_string(),
            source: source.into(),
        })
    }

    fn with_context<C: fmt::Display, F: FnOnce() -> C>(self, message: F) -> Result<T> {
        self.map_err(|source| Error::Context {
            message: message().to_string(),
            source: source.into(),
        })
    }
}

impl<T> Context<T> for Option<T> {
    fn context<C: fmt::Display>(self, message: C) -> Result<T> {
        self.ok_or_else(|| Error::Missing(message.to_string()))
    }

    fn with_context<C: fmt::Display, F: FnOnce() -> C>(self, message: F) -> Result<T> {
        self.ok_or_else(|| Error::Missing(message().to_string()))
    }
}

/// Returns [`Error::Invalid`] with a formatted message, converted into the function's
/// error type.
macro_rules! bail {
    ($($message:tt)+) => {
        return ::core::result::Result::Err(::core::convert::Into::into(
            $crate::error::Error::Invalid(::std::format!($($message)+)),
        ))
    };
}

/// Returns [`Error::Invalid`] with a formatted message unless `condition` holds.
macro_rules! ensure {
    ($condition:expr, $($message:tt)+) => {
        if $condition {
        } else {
            $crate::error::bail!($($message)+);
        }
    };
}

pub(crate) use {bail, ensure};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alternate_display_prints_the_chain() {
        let inner: Result<()> = Err(Error::Invalid("inner".into()));
        let error = inner.context("middle").context("outer").unwrap_err();
        assert_eq!(error.to_string(), "outer");
        assert_eq!(format!("{error:#}"), "outer: middle: inner");
    }

    #[test]
    fn none_becomes_missing() {
        let error = None::<u8>.context("absent").unwrap_err();
        assert!(matches!(error, Error::Missing(ref message) if message == "absent"));
    }

    #[test]
    fn macros_convert_into_the_return_type() {
        fn boxed(fail: bool) -> BoxResult<()> {
            ensure!(!fail, "failed {}", 1);
            Ok(())
        }
        let error = boxed(true).unwrap_err();
        assert_eq!(error.to_string(), "failed 1");
        assert!(error.downcast_ref::<Error>().is_some());
    }
}
