//! The engine-wide error carrier, its context trait and the outbound conversion.
//!
//! `?` converts any `std::error::Error + Send + Sync`
//! value into it, so a crate's `thiserror` enum needs no per-crate `From` impl.
//! Because of that blanket conversion, `Error` itself does not implement
//! `std::error::Error`; [`IntoStdError::into_std`] produces a [`StdErrorAdapter`]
//! that does, for sinks such as `Box<dyn std::error::Error>` or other error libraries.

use std::{
    any::Any,
    error::Error as StdError,
    fmt::{self, Debug, Display},
    ops::Deref,
};

type BoxedError = Box<dyn StdError + Send + Sync + 'static>;

/// The category of an [`Error`]. Context layers keep the kind of the error they wrap.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// An ad-hoc message from [`Error::msg`] or [`Context`] on an `Option`.
    Message,
    /// A caller passed a value outside the accepted range.
    InvalidInput,
    /// The operation is not valid in the current state.
    InvalidState,
    /// A schedule failed to build or validate.
    Schedule,
    /// A wrapped error from another crate (any `std::error::Error`).
    External,
}

/// The engine-wide error: a kind plus a wrapped `std::error::Error` chain.
///
/// `Display` prints the outermost message; the alternate form (`{:#}`) prints the
/// whole chain separated by `": "`.
pub struct Error {
    kind: ErrorKind,
    inner: BoxedError,
}

impl Error {
    /// An ad-hoc error carrying `message`, with kind [`ErrorKind::Message`].
    #[must_use]
    pub fn msg<M>(message: M) -> Self
    where
        M: Display + Debug + Send + Sync + 'static,
    {
        Self::new(ErrorKind::Message, message)
    }

    /// An error of the given `kind` carrying `message`.
    #[must_use]
    pub fn new<M>(kind: ErrorKind, message: M) -> Self
    where
        M: Display + Debug + Send + Sync + 'static,
    {
        Self {
            kind,
            inner: Box::new(MessageError(message)),
        }
    }

    /// Bridges an `anyhow::Error` during the expand phase. Its chain is kept as the
    /// source chain; the kind is [`ErrorKind::External`].
    pub fn from_anyhow(error: anyhow::Error) -> Self {
        Self::external(error.into())
    }

    /// The kind of this error, preserved through context layers and round trips.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// The outermost error as a trait object.
    pub fn as_dyn_error(&self) -> &(dyn StdError + Send + Sync + 'static) {
        &*self.inner
    }

    /// The cause of the outermost error, if any.
    pub fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.inner.source()
    }

    /// Iterates the outermost error, then each `source()` in turn.
    pub fn chain(&self) -> Chain<'_> {
        Chain {
            next: Some(self.as_dyn_error()),
        }
    }

    /// Wraps this error in a new outermost layer that displays `context`.
    #[must_use]
    pub fn context<C>(self, context: C) -> Self
    where
        C: Display + Send + Sync + 'static,
    {
        Self {
            kind: self.kind,
            inner: Box::new(ContextError {
                context,
                source: self.inner,
            }),
        }
    }

    fn external(inner: BoxedError) -> Self {
        Self {
            kind: ErrorKind::External,
            inner,
        }
    }

    fn from_adapter(adapter: StdErrorAdapter) -> Self {
        match adapter.inner.downcast::<ErrorBox>() {
            Ok(boxed) => boxed.0,
            Err(inner) => Self::external(Box::new(StdErrorAdapter { inner })),
        }
    }
}

impl<E> From<E> for Error
where
    E: StdError + Send + Sync + 'static,
{
    fn from(error: E) -> Self {
        // An adapter that carries an engine_core::Error unwraps to it, so kind() and
        // the chain survive a round trip. The downcast happens in place: `error` is
        // never moved into a box it could not be recovered from.
        let mut slot = Some(error);
        if let Some(adapter) = (&mut slot as &mut dyn Any)
            .downcast_mut::<Option<StdErrorAdapter>>()
            .and_then(Option::take)
        {
            return Self::from_adapter(adapter);
        }
        // The downcast above only takes `slot` when it holds an adapter.
        slot.map_or_else(
            || Self::msg("error value already taken"),
            |error| Self::external(Box::new(error)),
        )
    }
}

impl From<Error> for Box<dyn StdError + Send + Sync + 'static> {
    fn from(error: Error) -> Self {
        Box::new(ErrorBox(error))
    }
}

impl From<Error> for Box<dyn StdError + 'static> {
    fn from(error: Error) -> Self {
        Box::new(ErrorBox(error))
    }
}

impl Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.inner, f)?;
        if f.alternate() {
            for cause in self.chain().skip(1) {
                write!(f, ": {cause}")?;
            }
        }
        Ok(())
    }
}

impl Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            return f
                .debug_struct("Error")
                .field("kind", &self.kind)
                .field("inner", &self.inner)
                .finish();
        }
        write!(f, "{}", self.inner)?;
        let mut causes = self.chain().skip(1).peekable();
        if causes.peek().is_some() {
            write!(f, "\n\nCaused by:")?;
            for (index, cause) in causes.enumerate() {
                write!(f, "\n    {index}: {cause}")?;
            }
        }
        Ok(())
    }
}

impl Deref for Error {
    type Target = dyn StdError + Send + Sync + 'static;

    fn deref(&self) -> &Self::Target {
        self.as_dyn_error()
    }
}

impl AsRef<dyn StdError + Send + Sync + 'static> for Error {
    fn as_ref(&self) -> &(dyn StdError + Send + Sync + 'static) {
        self.as_dyn_error()
    }
}

impl AsRef<dyn StdError + 'static> for Error {
    fn as_ref(&self) -> &(dyn StdError + 'static) {
        self.as_dyn_error()
    }
}

/// Iterator over an error and its sources, from [`Error::chain`].
#[derive(Clone)]
#[must_use = "iterators are lazy and do nothing unless consumed"]
pub struct Chain<'a> {
    next: Option<&'a (dyn StdError + 'static)>,
}

impl<'a> Iterator for Chain<'a> {
    type Item = &'a (dyn StdError + 'static);

    fn next(&mut self) -> Option<Self::Item> {
        let current = self.next?;
        self.next = current.source();
        Some(current)
    }
}

/// Adds a context message to a failure, producing an [`Error`].
///
/// Implemented for `Result<T, E>` where `E` converts into [`Error`] (any
/// `std::error::Error + Send + Sync + 'static`, or `Error` itself), and for
/// `Option<T>`, where `None` becomes an [`ErrorKind::Message`] error.
pub trait Context<T> {
    /// Wraps the error with `context`.
    ///
    /// # Errors
    ///
    /// Returns the wrapped error when `self` is a failure.
    fn context<C>(self, context: C) -> Result<T, Error>
    where
        C: Display + Send + Sync + 'static;

    /// Wraps the error with the context `f` returns, evaluated only on failure.
    ///
    /// # Errors
    ///
    /// Returns the wrapped error when `self` is a failure.
    fn with_context<C, F>(self, f: F) -> Result<T, Error>
    where
        C: Display + Send + Sync + 'static,
        F: FnOnce() -> C;
}

impl<T, E> Context<T> for Result<T, E>
where
    E: Into<Error>,
{
    fn context<C>(self, context: C) -> Result<T, Error>
    where
        C: Display + Send + Sync + 'static,
    {
        self.map_err(|error| error.into().context(context))
    }

    fn with_context<C, F>(self, f: F) -> Result<T, Error>
    where
        C: Display + Send + Sync + 'static,
        F: FnOnce() -> C,
    {
        self.map_err(|error| error.into().context(f()))
    }
}

impl<T> Context<T> for Option<T> {
    fn context<C>(self, context: C) -> Result<T, Error>
    where
        C: Display + Send + Sync + 'static,
    {
        self.ok_or_else(|| Error::msg(DisplayMessage(context)))
    }

    fn with_context<C, F>(self, f: F) -> Result<T, Error>
    where
        C: Display + Send + Sync + 'static,
        F: FnOnce() -> C,
    {
        self.ok_or_else(|| Error::msg(DisplayMessage(f())))
    }
}

/// A `std::error::Error` wrapper, so an engine error can flow into sinks such as
/// `Box<dyn std::error::Error>` or other error libraries with `?`.
///
/// `Display` and `Debug` come from the wrapped error and `source()` delegates to
/// it, so the whole source chain survives. Converting the adapter back into
/// [`Error`] (with `?` or `.into()`) returns the original error unchanged.
pub struct StdErrorAdapter {
    inner: BoxedError,
}

impl StdErrorAdapter {
    /// The wrapped error.
    pub fn into_inner(self) -> Box<dyn StdError + Send + Sync + 'static> {
        self.inner
    }
}

impl Display for StdErrorAdapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.inner, f)
    }
}

impl Debug for StdErrorAdapter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Debug::fmt(&self.inner, f)
    }
}

impl StdError for StdErrorAdapter {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.inner.source()
    }
}

/// Converts an engine-core failure into a `std::error::Error` value.
///
/// Code that uses another error library calls engine-core with
/// `.map_err(IntoStdError::into_std)?`, which type-checks whichever
/// `engine_core::Result` alias is active.
pub trait IntoStdError {
    /// Wraps `self` in a [`StdErrorAdapter`].
    fn into_std(self) -> StdErrorAdapter;
}

impl IntoStdError for Error {
    fn into_std(self) -> StdErrorAdapter {
        StdErrorAdapter {
            inner: Box::new(ErrorBox(self)),
        }
    }
}

// Expand bridge: deleted by the contract step together with the anyhow alias.
impl IntoStdError for anyhow::Error {
    fn into_std(self) -> StdErrorAdapter {
        StdErrorAdapter { inner: self.into() }
    }
}

/// Expand bridge, deleted by the contract step: under the default `anyhow::Result`
/// alias, `?` and `.into()` turn an [`Error`] into an `anyhow::Error`, so code that
/// returns `engine_core::Result` compiles under both aliases. The kind is not kept.
#[cfg(not(engine_typed_result))]
impl From<Error> for anyhow::Error {
    fn from(error: Error) -> Self {
        anyhow::Error::from(error.into_std())
    }
}

/// An `Error` presented as a `std::error::Error`, so an adapter can be downcast
/// back to the original value.
struct ErrorBox(Error);

impl Display for ErrorBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.0.inner, f)
    }
}

impl Debug for ErrorBox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Debug::fmt(&self.0, f)
    }
}

impl StdError for ErrorBox {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.0.source()
    }
}

struct MessageError<M>(M);

impl<M: Display> Display for MessageError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.0, f)
    }
}

impl<M: Debug> Debug for MessageError<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Debug::fmt(&self.0, f)
    }
}

impl<M: Display + Debug> StdError for MessageError<M> {}

/// A `Display`-only message; `Debug` prints the same text.
struct DisplayMessage<C>(C);

impl<C: Display> Display for DisplayMessage<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.0, f)
    }
}

impl<C: Display> Debug for DisplayMessage<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0.to_string())
    }
}

struct ContextError<C> {
    context: C,
    source: BoxedError,
}

impl<C: Display> Display for ContextError<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        Display::fmt(&self.context, f)
    }
}

impl<C: Display> Debug for ContextError<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContextError")
            .field("context", &format_args!("{}", self.context))
            .field("source", &self.source)
            .finish()
    }
}

impl<C: Display> StdError for ContextError<C> {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        Some(&*self.source)
    }
}

/// Converts an internal [`Error`] into the error type of the active
/// `crate::Result` alias.
#[cfg(engine_typed_result)]
pub(crate) fn lift(error: Error) -> Error {
    error
}

/// Converts an internal [`Error`] into the error type of the active
/// `crate::Result` alias.
#[cfg(not(engine_typed_result))]
pub(crate) fn lift(error: Error) -> anyhow::Error {
    error.into()
}
