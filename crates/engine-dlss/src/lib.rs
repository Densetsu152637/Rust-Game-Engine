//! DLSS capabilities are separate features, never inferred from a marketing version.
//! The optional native adapter performs NGX super resolution, ray reconstruction and frame generation
//! (generation only; presenting generated frames is the renderer's job, see
//! docs/dlss.md). Ordinary builds need no
//! NVIDIA SDK and must continue using their normal render path.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::undocumented_unsafe_blocks
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use std::path::PathBuf;

/// A DLSS capability, each with its own requirements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Feature {
    /// Upscaling and anti-aliasing (DLSS SR and DLAA).
    SuperResolution,
    /// Generation of frames between two rendered frames (DLSS-G).
    FrameGeneration,
    /// Ray-traced lighting reconstruction with the Vulkan DLSSD adapter.
    RayReconstruction,
    /// Neural rendering; no public SDK ABI.
    NeuralRendering,
}

/// Super resolution quality mode; NGX chooses the render size for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// NGX maximum-performance mode.
    Performance,
    /// NGX balanced mode.
    Balanced,
    /// NGX maximum-quality mode.
    Quality,
    /// NGX ultra-performance mode.
    UltraPerformance,
    /// Anti-aliasing at native resolution.
    Dlaa,
}

impl Quality {
    #[cfg(ngx_available)]
    fn native(self) -> i32 {
        match self {
            Self::Performance => 0,
            Self::Balanced => 1,
            Self::Quality => 2,
            Self::UltraPerformance => 3,
            Self::Dlaa => 5,
        }
    }
}

/// Why a DLSS operation could not be completed.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// This build, machine, driver or runtime cannot provide the feature.
    #[error("{0}")]
    Unavailable(String),
    /// The caller supplied values or resources the contract rejects.
    #[error("{0}")]
    InvalidInput(String),
    /// An NGX call returned a failure code.
    #[error("NGX {operation} failed (0x{code:08x})")]
    Native {
        /// The step that failed.
        operation: &'static str,
        /// The raw NGX result code.
        code: u32,
    },
    /// wgpu or Vulkan reported a failure.
    #[error("{0}")]
    Gpu(String),
}
/// A DLSS result with this crate's [`Error`].
pub type Result<T> = std::result::Result<T, Error>;

/// Build availability only; hardware/driver/plugin support is checked by Session::new.
///
/// # Errors
///
/// [`Error::Unavailable`] when this build has no adapter for `feature`.
///
/// # Examples
///
/// ```
/// use engine_dlss::{Error, Feature, build_support};
///
/// let support = build_support(Feature::NeuralRendering);
/// assert!(matches!(support, Err(Error::Unavailable(_))));
/// ```
pub fn build_support(feature: Feature) -> Result<()> {
    match feature {
        Feature::SuperResolution if cfg!(ngx_available) => Ok(()),
        Feature::SuperResolution => Err(Error::Unavailable("NGX Vulkan adapter not built; enable ngx-vulkan with NGX_SDK_DIR and VULKAN_HEADERS_DIR on Windows/Linux".into())),
        Feature::FrameGeneration if cfg!(ngx_available) => Ok(()),
        Feature::FrameGeneration => Err(Error::Unavailable("NGX DLSS Frame Generation adapter not built; enable ngx-vulkan with NGX_SDK_DIR and VULKAN_HEADERS_DIR on Windows/Linux. Generated frames still need the renderer's presentation integration".into())),
        Feature::RayReconstruction if cfg!(ngx_available) => Ok(()),
        Feature::RayReconstruction => Err(Error::Unavailable("Ray Reconstruction adapter not built; enable ngx-vulkan with NGX_SDK_DIR and VULKAN_HEADERS_DIR on Windows/Linux".into())),
        Feature::NeuralRendering => Err(Error::Unavailable("DLSS 5 neural rendering has no ABI in the inspected public SDK v310.9.16; NVIDIA developer SDK/runtime/model access is required".into())),
    }
}

/// Per-frame super resolution constants.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    /// Projection jitter in render pixels. Motion vectors exclude jitter.
    pub jitter: [f32; 2],
    /// Multiply stored motion components by these values to obtain pixel motion.
    pub motion_scale: [f32; 2],
    /// Discard history, for example after a camera cut.
    pub reset: bool,
    /// Time since the previous frame in milliseconds.
    pub delta_ms: f32,
}
impl Default for Frame {
    fn default() -> Self {
        Self {
            jitter: [0.; 2],
            motion_scale: [1.; 2],
            reset: true,
            delta_ms: 16.6667,
        }
    }
}
impl Frame {
    /// Check the constants before evaluation.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidInput`] unless every value is finite, the motion scale is
    /// nonzero and the frame time is positive.
    ///
    /// # Examples
    ///
    /// ```
    /// assert!(engine_dlss::Frame::default().validate().is_ok());
    /// ```
    pub fn validate(&self) -> Result<()> {
        if !self
            .jitter
            .into_iter()
            .chain(self.motion_scale)
            .chain([self.delta_ms])
            .all(f32::is_finite)
            || self.delta_ms <= 0.
            || self.motion_scale.contains(&0.)
        {
            return Err(Error::InvalidInput(
                "DLSS frame requires finite jitter, nonzero motion scale, and positive frame time"
                    .into(),
            ));
        }
        Ok(())
    }
}

/// NGX project IDs are GUID-shaped (`8-4-4-4-12` hexadecimal digits).
///
/// ```
/// assert!(engine_dlss::is_project_id("c8091997-e7fa-48f6-8ef7-bf2211936fb5"));
/// assert!(!engine_dlss::is_project_id("test"));
/// ```
pub fn is_project_id(id: &str) -> bool {
    let groups: Vec<&str> = id.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(g, n)| g.len() == n && g.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Runtime and log paths must be explicit absolute directories. The runtime
/// directory must contain the official NVIDIA plugins for the requested features.
#[derive(Clone, Debug)]
pub struct SessionOptions {
    /// GUID-shaped NGX project ID, see [`is_project_id`].
    pub project_id: String,
    /// Absolute directory holding the official NVIDIA runtime libraries.
    pub runtime_dir: PathBuf,
    /// Absolute existing directory for NGX logs.
    pub log_dir: PathBuf,
    /// Width and height of the upscaled output.
    pub output_size: [u32; 2],
    /// Quality mode, which decides the render size.
    pub quality: Quality,
}
/// What a live SR or RR session reports about itself.
#[derive(Clone, Debug)]
pub struct Status {
    /// Vulkan physical device name.
    pub device_name: String,
    /// Vulkan driver version of the device.
    pub driver_version: u32,
    /// NGX-reported minimum driver as `[major, minor]`.
    pub minimum_driver: [u32; 2],
    /// NGX API version of the SDK headers the adapter was built with.
    pub sdk_api_version: u32,
    /// None means the plugin version was not queried; no marketing version is inferred.
    pub runtime_version: Option<String>,
    /// Input color, depth and motion size.
    pub render_size: [u32; 2],
    /// Upscaled output size.
    pub output_size: [u32; 2],
    /// Successful evaluations.
    pub evaluated_frames: u64,
}

mod framegen;
mod reconstruction;
#[cfg(any(ngx_available, test))]
mod runtime;
#[cfg(ngx_available)]
pub use framegen::FrameGenerator;
#[cfg(feature = "ngx-vulkan")]
pub use framegen::GenerationInputs;
pub use framegen::{
    Camera, ColorFormat, FrameGenerationOptions, FrameGenerationStatus, Generated, GenerationFrame,
    Interpolation,
};
#[cfg(feature = "ngx-vulkan")]
pub use reconstruction::RayReconstruction;
pub use reconstruction::ReconstructionFrame;
#[cfg(all(feature = "ngx-vulkan", not(ngx_available)))]
pub use unavailable::FrameGenerator;

#[cfg(ngx_available)]
mod native;
#[cfg(ngx_available)]
pub use native::{Context, Session, create_device, create_device_for_features};
#[cfg(all(feature = "ngx-vulkan", not(ngx_available)))]
mod unavailable;
#[cfg(all(feature = "ngx-vulkan", not(ngx_available)))]
pub use unavailable::{Context, Session, create_device, create_device_for_features};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_does_not_enable_unimplemented_features() {
        assert!(build_support(Feature::NeuralRendering).is_err());
        assert_eq!(
            build_support(Feature::RayReconstruction).is_ok(),
            cfg!(ngx_available)
        );
    }
    #[test]
    fn project_ids_must_be_guid_shaped() {
        assert!(is_project_id("c8091997-e7fa-48f6-8ef7-bf2211936fb5"));
        assert!(is_project_id("C8091997-E7FA-48F6-8EF7-BF2211936FB5"));
        for bad in [
            "",
            "test",
            "c8091997e7fa48f68ef7bf2211936fb5",
            "c8091997-e7fa-48f6-8ef7-bf2211936fb",
            "g8091997-e7fa-48f6-8ef7-bf2211936fb5",
            "c8091997-e7fa-48f6-8ef7-bf2211936fb5-00",
        ] {
            assert!(!is_project_id(bad), "{bad}");
        }
    }
    #[test]
    fn frame_generation_support_follows_the_native_build() {
        let support = build_support(Feature::FrameGeneration);
        if cfg!(ngx_available) {
            assert!(support.is_ok());
        } else {
            let Err(Error::Unavailable(message)) = support else {
                panic!("expected an unavailable FG build: {support:?}");
            };
            assert!(message.contains("Frame Generation adapter not built"));
            assert!(message.contains("NGX_SDK_DIR"));
        }
    }
    #[test]
    fn invalid_temporal_inputs_are_rejected() {
        assert!(Frame::default().validate().is_ok());
        assert!(
            Frame {
                jitter: [f32::NAN, 0.],
                ..Frame::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Frame {
                delta_ms: 0.,
                ..Frame::default()
            }
            .validate()
            .is_err()
        );
        assert!(
            Frame {
                motion_scale: [0., 1.],
                ..Frame::default()
            }
            .validate()
            .is_err()
        );
    }
}
