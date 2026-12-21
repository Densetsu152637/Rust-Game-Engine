//! ONNX model loading and bounded CPU inference for the engine.
//!
//! * [`Model`] parses an ONNX protobuf with the pure-Rust `tract` runtime after a bounded
//!   pre-validation pass (size, node count, no external data, no training graphs), fixes
//!   every input to a concrete shape, optimises it and checks every intermediate tensor
//!   against [`ModelLimits::max_tensor_elements`].
//! * [`Tensor`] is the engine-facing tensor type with helpers that build tensors from
//!   engine data (vectors, RGBA images).
//! * [`InferenceRuntime`] runs jobs on worker threads with a bounded queue, so ECS systems
//!   submit work and poll completions without blocking a frame.
//! * [`BackendStatus`] reports which execution backend is in use. Only the CPU backend
//!   exists; GPU execution is reported as unavailable with its reason.
//!
//! Every failure is an [`MlError`] with a stable `ml.<area>.<reason>` code. Dependencies:
//! `tract-onnx` (runtime and ONNX protobuf types), `prost` (protobuf decoding), `serde`
//! (tensor serialisation) and `thiserror` (the error type).
//!
//! ```
//! use engine_ml::{InferenceRuntime, LoadOptions, Model, RuntimeConfig, Tensor, fixtures};
//! use std::sync::Arc;
//!
//! // `double_row` computes `output = input + input` for a `[1, 3]` f32 row.
//! let model = Arc::new(Model::load(&fixtures::double_row(), LoadOptions::default())?);
//! let input = Tensor::row(&[1.0, -2.0, 0.5])?;
//! let output = model.run(std::slice::from_ref(&input))?;
//! assert_eq!(output[0].as_f32(), Some(&[2.0, -4.0, 1.0][..]));
//!
//! // The same job on a worker thread: submit, then poll once per frame.
//! let mut runtime = InferenceRuntime::new(RuntimeConfig::default())?;
//! let id = runtime.submit(model, vec![input])?;
//! let done = loop {
//!     if let Some(done) = runtime.poll() {
//!         break done;
//!     }
//!     std::thread::yield_now();
//! };
//! assert_eq!(done.id, id);
//! assert_eq!(done.result?[0].as_f32(), Some(&[2.0, -4.0, 1.0][..]));
//!
//! // Empty bytes are not a model.
//! let error = Model::load(&[], LoadOptions::default()).err().map(|e| e.code());
//! assert_eq!(error, Some("ml.model.invalid"));
//! # Ok::<(), engine_ml::MlError>(())
//! ```
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod error;
pub mod fixtures;
mod model;
mod runtime;
mod tensor;

pub use error::{MlError, Result};
pub use model::{
    DimInfo, LoadOptions, Model, ModelInfo, ModelLimits, TensorInfo, inspect, inspect_path,
};
pub use runtime::{
    BackendStatus, Completion, InferenceRuntime, JobId, RuntimeConfig, backend_status,
};
pub use tensor::{DType, Tensor, TensorData};
