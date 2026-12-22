//! The error type of the crate's library modules and the crate-private helpers that
//! build it. The runner ([`crate::run`] and friends) is the application boundary and
//! returns `anyhow::Result`, into which [`Error`] converts with `?`.

use crate::ActiveIndirectBudgetExceeded;
use std::{error::Error as StdError, fmt};

/// A boxed error from code outside this crate, such as `engine-render-wgpu`.
pub type BoxError = Box<dyn StdError + Send + Sync + 'static>;

/// The result of this crate's library functions.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// An error from the desktop host's library modules.
///
/// `Display` prints the outermost message. The alternate form (`{:#}`) of a
/// [`Context`](Error::Context) or [`External`](Error::External) error appends the source
/// chain separated by `": "`.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// An input or the host's state failed a precondition.
    #[error("{0}")]
    Invalid(String),
    /// A value or resource the operation needs is absent.
    #[error("{0}")]
    Missing(String),
    /// A failure with a message describing what was being done.
    #[error(fmt = fmt_context)]
    Context {
        /// What was being done when `source` failed.
        message: String,
        /// The underlying failure.
        source: BoxError,
    },
    /// The authored indirect lighting of all active views exceeds its budget.
    #[error(transparent)]
    IndirectBudget(#[from] ActiveIndirectBudgetExceeded),
    /// A failure from a dependency, passed through unchanged.
    #[error(transparent)]
    External(ExternalError),
}

impl Error {
    /// Wraps a dependency's error without adding a message.
    #[must_use]
    pub fn external(error: impl Into<BoxError>) -> Self {
        Self::External(ExternalError(error.into()))
    }
}

macro_rules! external_from {
    ($($source:ty),+ $(,)?) => {
        $(impl From<$source> for Error {
            fn from(error: $source) -> Self {
                Self::external(error)
            }
        })+
    };
}

external_from!(
    BoxError,
    engine_core::StdErrorAdapter,
    engine_project::Error,
    engine_render::RenderError,
    engine_render_pipeline::Error,
    engine_render_post_effects::PostEffectsError,
    engine_render_rt::RtError,
);

/// The error inside [`Error::External`].
///
/// `Display` and `source` forward to the wrapped error. The alternate form (`{:#}`)
/// also appends the wrapped error's source chain separated by `": "`.
#[derive(Debug)]
pub struct ExternalError(BoxError);

impl ExternalError {
    /// Borrows the wrapped error, for example to downcast it.
    pub fn get_ref(&self) -> &(dyn StdError + Send + Sync + 'static) {
        self.0.as_ref()
    }

    /// Returns the wrapped error.
    pub fn into_inner(self) -> BoxError {
        self.0
    }
}

impl fmt::Display for ExternalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)?;
        if f.alternate() {
            write_chain(self.0.source(), f)?;
        }
        Ok(())
    }
}

impl StdError for ExternalError {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.0.source()
    }
}

/// Writes a context layer: the message, then the source chain in the alternate form.
fn fmt_context(message: &str, source: &BoxError, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(message)?;
    if f.alternate() {
        write_chain(Some(source.as_ref()), f)?;
    }
    Ok(())
}

/// Writes `": {error}"` for `first` and each error in its source chain.
fn write_chain(
    first: Option<&(dyn StdError + 'static)>,
    f: &mut fmt::Formatter<'_>,
) -> fmt::Result {
    let mut next = first;
    while let Some(error) = next {
        write!(f, ": {error}")?;
        next = error.source();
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

    fn inner() -> Error {
        Error::Invalid("inner".into())
    }

    #[test]
    fn context_keeps_the_message_and_the_source() {
        let failed: Result<()> = Err(inner());
        let error = failed.context("outer").unwrap_err();
        assert_eq!(error.to_string(), "outer");
        assert_eq!(format!("{error:#}"), "outer: inner");
        assert_eq!(
            StdError::source(&error).map(ToString::to_string),
            Some("inner".into())
        );
    }

    #[test]
    fn external_forwards_without_repeating_itself() {
        let failed: Result<()> = Err(inner());
        let wrapped = Error::external(failed.context("outer").unwrap_err());
        assert_eq!(wrapped.to_string(), "outer");
        assert_eq!(format!("{wrapped:#}"), "outer: inner");
    }
}
