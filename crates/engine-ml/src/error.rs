//! The crate's error type. Every variant has a stable code, `ml.<area>.<reason>`.

/// A failure of model loading, tensor construction or inference.
///
/// [`MlError::code`] is stable and machine readable; several variants may share a code
/// when they differ only in detail. The message (`Display`) is `"<code>: <detail>"`, and
/// [`MlError::message`] is the detail alone.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MlError {
    /// The ONNX bytes are malformed, use an unsupported feature, or the compiler
    /// rejected or panicked on them (`ml.model.invalid`).
    #[error("ml.model.invalid: {0}")]
    InvalidModel(String),
    /// A resource bound is exceeded (a [`ModelLimits`](crate::ModelLimits) field, or the
    /// fixed rank-16 or 64-input/output caps), or a shape has a zero dimension
    /// (`ml.model.limit`).
    #[error("ml.model.limit: {0}")]
    Limit(&'static str),
    /// Reading a model file failed (`ml.model.io`).
    #[error("ml.model.io: {0}")]
    Io(String),
    /// The number of inputs differs from the model's (`ml.input.count`).
    #[error("ml.input.count: wrong number of inputs")]
    InputCount,
    /// An input's shape or dtype differs from the model's (`ml.input.type`).
    #[error("ml.input.type: input shape or dtype mismatch")]
    InputMismatch,
    /// The CPU runtime returned an error while running the plan (`ml.inference.failed`).
    #[error("ml.inference.failed: {0}")]
    InferenceFailed(String),
    /// The CPU runtime panicked while running a queued job (`ml.inference.panic`).
    #[error("ml.inference.panic: CPU inference panicked")]
    InferencePanicked,
    /// Every process-wide job identifier has been used (`ml.job.exhausted`).
    #[error("ml.job.exhausted: process-wide job identifiers exhausted")]
    JobIdsExhausted,
    /// The job was cancelled, or its runtime dropped, before it completed
    /// (`ml.job.cancelled`).
    #[error("ml.job.cancelled: inference job cancelled")]
    Cancelled,
    /// The job id is unknown to this runtime or its completion was already polled
    /// (`ml.job.unknown`).
    #[error("ml.job.unknown: unknown or consumed job")]
    UnknownJob,
    /// [`RuntimeConfig`](crate::RuntimeConfig) is out of range (`ml.runtime.config`).
    #[error("ml.runtime.config: workers must be 1..=32 and max_jobs 1..=1024")]
    InvalidConfig,
    /// A worker thread could not be spawned (`ml.runtime.thread`).
    #[error("ml.runtime.thread: {0}")]
    ThreadSpawn(String),
    /// The runtime already holds `max_jobs` outstanding jobs (`ml.runtime.full`).
    #[error("ml.runtime.full: poll completions before submitting more jobs")]
    QueueFull,
    /// The runtime's job queue is closed (`ml.runtime.closed`).
    #[error("ml.runtime.closed: runtime is closed")]
    RuntimeClosed,
    /// The worker queue rejected the job because every worker has exited
    /// (`ml.runtime.closed`).
    #[error("ml.runtime.closed: worker queue unavailable")]
    QueueUnavailable,
    /// The job's worker went away without reporting a result (`ml.runtime.worker`).
    #[error("ml.runtime.worker: worker disconnected")]
    WorkerDisconnected,
    /// The element count differs from the shape's product (`ml.tensor.shape`).
    #[error("ml.tensor.shape: shape {shape:?} needs {expected} elements, got {actual}")]
    ShapeMismatch {
        /// The requested shape.
        shape: Vec<usize>,
        /// The shape's element count.
        expected: usize,
        /// The number of elements supplied.
        actual: usize,
    },
    /// The shape's element count overflows `usize` (`ml.tensor.shape`).
    #[error("ml.tensor.shape: tensor element count overflows")]
    ElementCountOverflow,
    /// An f32 tensor holds NaN or an infinity (`ml.tensor.non_finite`).
    #[error("ml.tensor.non_finite: f32 tensors must contain only finite values")]
    NonFinite,
    /// An RGBA buffer does not hold `width * height * 4` bytes (`ml.tensor.image`).
    #[error("ml.tensor.image: RGBA buffer must hold width * height * 4 bytes")]
    InvalidImage,
    /// Converting to or from the runtime's tensor type failed (`ml.tensor.convert`).
    #[error("ml.tensor.convert: {0}")]
    Convert(String),
    /// A model output uses an element type the engine does not exchange
    /// (`ml.tensor.dtype`).
    #[error("ml.tensor.dtype: unsupported output type {datum}")]
    UnsupportedDType {
        /// The runtime's name for the element type.
        datum: String,
    },
}

impl MlError {
    /// Stable machine-readable code, `ml.<area>.<reason>`.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidModel(_) => "ml.model.invalid",
            Self::Limit(_) => "ml.model.limit",
            Self::Io(_) => "ml.model.io",
            Self::InputCount => "ml.input.count",
            Self::InputMismatch => "ml.input.type",
            Self::InferenceFailed(_) => "ml.inference.failed",
            Self::InferencePanicked => "ml.inference.panic",
            Self::JobIdsExhausted => "ml.job.exhausted",
            Self::Cancelled => "ml.job.cancelled",
            Self::UnknownJob => "ml.job.unknown",
            Self::InvalidConfig => "ml.runtime.config",
            Self::ThreadSpawn(_) => "ml.runtime.thread",
            Self::QueueFull => "ml.runtime.full",
            Self::RuntimeClosed | Self::QueueUnavailable => "ml.runtime.closed",
            Self::WorkerDisconnected => "ml.runtime.worker",
            Self::ShapeMismatch { .. } | Self::ElementCountOverflow => "ml.tensor.shape",
            Self::NonFinite => "ml.tensor.non_finite",
            Self::InvalidImage => "ml.tensor.image",
            Self::Convert(_) => "ml.tensor.convert",
            Self::UnsupportedDType { .. } => "ml.tensor.dtype",
        }
    }

    /// The human-readable detail: the message without its `"<code>: "` prefix.
    #[must_use]
    pub fn message(&self) -> String {
        let text = self.to_string();
        match text
            .strip_prefix(self.code())
            .and_then(|rest| rest.strip_prefix(": "))
        {
            Some(detail) => detail.to_owned(),
            None => text,
        }
    }

    /// [`MlError::InvalidModel`] from any displayable failure.
    pub(crate) fn invalid(message: impl ToString) -> Self {
        Self::InvalidModel(message.to_string())
    }
}

/// Crate result alias.
pub type Result<T> = std::result::Result<T, MlError>;

#[cfg(test)]
mod tests {
    use super::MlError;

    /// Every variant with the literal stable code it must keep.
    fn every_variant() -> Vec<(MlError, &'static str)> {
        vec![
            (
                MlError::InvalidModel("missing graph".into()),
                "ml.model.invalid",
            ),
            (MlError::Limit("node limit exceeded"), "ml.model.limit"),
            (MlError::Io("not found".into()), "ml.model.io"),
            (MlError::InputCount, "ml.input.count"),
            (MlError::InputMismatch, "ml.input.type"),
            (
                MlError::InferenceFailed("bad gather".into()),
                "ml.inference.failed",
            ),
            (MlError::InferencePanicked, "ml.inference.panic"),
            (MlError::JobIdsExhausted, "ml.job.exhausted"),
            (MlError::Cancelled, "ml.job.cancelled"),
            (MlError::UnknownJob, "ml.job.unknown"),
            (MlError::InvalidConfig, "ml.runtime.config"),
            (
                MlError::ThreadSpawn("no threads".into()),
                "ml.runtime.thread",
            ),
            (MlError::QueueFull, "ml.runtime.full"),
            (MlError::RuntimeClosed, "ml.runtime.closed"),
            (MlError::QueueUnavailable, "ml.runtime.closed"),
            (MlError::WorkerDisconnected, "ml.runtime.worker"),
            (
                MlError::ShapeMismatch {
                    shape: vec![2, 2],
                    expected: 4,
                    actual: 3,
                },
                "ml.tensor.shape",
            ),
            (MlError::ElementCountOverflow, "ml.tensor.shape"),
            (MlError::NonFinite, "ml.tensor.non_finite"),
            (MlError::InvalidImage, "ml.tensor.image"),
            (MlError::Convert("layout".into()), "ml.tensor.convert"),
            (
                MlError::UnsupportedDType {
                    datum: "F64".into(),
                },
                "ml.tensor.dtype",
            ),
        ]
    }

    #[test]
    fn every_variant_keeps_its_stable_code() {
        for (error, code) in every_variant() {
            assert_eq!(error.code(), code, "{error:?}");
        }
    }

    #[test]
    fn every_message_starts_with_its_code() {
        for (error, _) in every_variant() {
            let text = error.to_string();
            let prefix = format!("{}: ", error.code());
            assert!(text.starts_with(&prefix), "{text}");
            assert_eq!(error.message(), text[prefix.len()..], "{text}");
        }
    }

    #[test]
    fn messages_match_the_previous_wording() {
        assert_eq!(
            MlError::ShapeMismatch {
                shape: vec![2, 2],
                expected: 4,
                actual: 3,
            }
            .to_string(),
            "ml.tensor.shape: shape [2, 2] needs 4 elements, got 3"
        );
        assert_eq!(
            MlError::UnsupportedDType {
                datum: "F64".into()
            }
            .message(),
            "unsupported output type F64"
        );
        assert_eq!(
            MlError::Limit("node limit exceeded").message(),
            "node limit exceeded"
        );
    }
}
