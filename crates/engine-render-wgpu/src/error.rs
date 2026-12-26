//! [`GpuError`], the typed error of the native device API, and the mapping of
//! wgpu failures onto [`RenderError`].

use crate::context::GpuContext;
use crate::requirements::RequirementError;
use engine_render::{RenderError, Result};
use std::error::Error;
use std::fmt;

/// Failure of the native device API: [`GpuContext`], offscreen targets and
/// texture readback.
///
/// `{}` prints what failed; `{:#}` appends the chain of causes.
#[derive(Debug)]
#[non_exhaustive]
pub enum GpuError {
    /// No adapter satisfies the request.
    NoAdapter(wgpu::RequestAdapterError),
    /// The adapter refused to create a device.
    DeviceRequest(wgpu::RequestDeviceError),
    /// The adapter cannot meet the composed device requirements.
    Requirements(RequirementError),
    /// A device created by the caller does not meet the requirements.
    AdoptedDevice(RequirementError),
    /// Sticky device errors joined with `; `, or a software Vulkan adapter
    /// identity mismatch in CI probe builds.
    Faults(String),
    /// A thread panicked while holding the device error log.
    ErrorLogPoisoned,
    /// Waiting for the device to go idle failed.
    Wait(wgpu::PollError),
    /// An offscreen target with a zero side.
    InvalidTargetSize,
    /// An offscreen target larger than the device limit.
    TargetTooLarge,
    /// The bytes of one readback row overflow `u32`.
    RowOverflow,
    /// The readback buffer would exceed the device buffer limit.
    ReadbackTooLarge,
    /// The buffer map callback did not run in time.
    ReadbackTimeout(std::sync::mpsc::RecvTimeoutError),
    /// Mapping the readback buffer failed.
    Map(wgpu::BufferAsyncError),
    /// The mapped readback range could not be accessed.
    MappedRange(wgpu::MapRangeError),
}

impl fmt::Display for GpuError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoAdapter(_) => f.write_str("no compatible GPU adapter"),
            Self::DeviceRequest(_) => f.write_str("GPU device creation failed"),
            Self::Requirements(reason) => write!(f, "GPU device requirements: {reason}"),
            Self::AdoptedDevice(reason) => write!(f, "adopted GPU device: {reason}"),
            Self::Faults(messages) => f.write_str(messages),
            Self::ErrorLogPoisoned => f.write_str("GPU error mutex poisoned"),
            Self::Wait(_) => f.write_str("waiting for GPU"),
            Self::InvalidTargetSize => f.write_str("offscreen size must be positive"),
            Self::TargetTooLarge => f.write_str("offscreen size exceeds device limit"),
            Self::RowOverflow => f.write_str("readback row overflow"),
            Self::ReadbackTooLarge => f.write_str("readback exceeds buffer limit"),
            Self::ReadbackTimeout(_) => f.write_str("readback callback timed out"),
            Self::Map(_) => f.write_str("mapping readback buffer"),
            Self::MappedRange(_) => f.write_str("accessing mapped readback"),
        }?;
        if f.alternate() {
            let mut cause = self.source();
            while let Some(error) = cause {
                write!(f, ": {error}")?;
                cause = error.source();
            }
        }
        Ok(())
    }
}

impl Error for GpuError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::NoAdapter(error) => Some(error),
            Self::DeviceRequest(error) => Some(error),
            Self::Wait(error) => Some(error),
            Self::ReadbackTimeout(error) => Some(error),
            Self::Map(error) => Some(error),
            Self::MappedRange(error) => Some(error),
            // The requirement failure is already part of the message.
            Self::Requirements(_)
            | Self::AdoptedDevice(_)
            | Self::Faults(_)
            | Self::ErrorLogPoisoned
            | Self::InvalidTargetSize
            | Self::TargetTooLarge
            | Self::RowOverflow
            | Self::ReadbackTooLarge => None,
        }
    }
}

/// Fail with the sticky GPU error log, if any: device loss maps to
/// [`RenderError::DeviceLost`], validation errors to [`RenderError::Backend`].
pub(crate) fn check_gpu(gpu: &GpuContext) -> Result<()> {
    match gpu.failure() {
        None => Ok(()),
        Some((true, message)) => Err(RenderError::DeviceLost(message)),
        Some((false, message)) => Err(RenderError::Backend(message)),
    }
}

/// Prefer the recorded GPU failure (it names the root cause); otherwise wrap
/// `error` as a backend failure.
pub(crate) fn wgpu_error(gpu: &GpuContext, error: &GpuError) -> RenderError {
    match check_gpu(gpu) {
        Err(recorded) => recorded,
        Ok(()) => RenderError::Backend(format!("{error:#}")),
    }
}

/// Wrap a displayable failure of a wgpu call as a backend error.
pub(crate) fn backend_error(context: &str, error: impl std::fmt::Display) -> RenderError {
    RenderError::Backend(format!("{context}: {error}"))
}
