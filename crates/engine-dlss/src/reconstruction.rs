//! Ray Reconstruction uses its own NGX capability and guide textures.
use crate::{Error, Frame, Result};

/// Temporal inputs and unjittered camera matrices in row-major NGX order.
#[derive(Clone, Copy, Debug)]
pub struct ReconstructionFrame {
    /// Render-pixel jitter, motion conversion, history reset and frame time.
    pub frame: Frame,
    /// Transform from world space to the current camera.
    pub world_to_view: [f32; 16],
    /// Projection matching the hardware depth buffer.
    pub view_to_clip: [f32; 16],
}

impl ReconstructionFrame {
    /// Check temporal inputs and camera transforms before recording commands.
    ///
    /// # Errors
    ///
    /// Returns [`Error::InvalidInput`] for invalid temporal inputs, nonfinite
    /// matrix elements or zero rows.
    pub fn validate(&self) -> Result<()> {
        self.frame.validate()?;
        for matrix in [&self.world_to_view, &self.view_to_clip] {
            for row in matrix.as_chunks::<4>().0 {
                if !row.iter().all(|x| x.is_finite()) || row.iter().all(|&x| x == 0.) {
                    return Err(Error::InvalidInput("invalid RR camera transform".into()));
                }
            }
        }
        Ok(())
    }
}

#[cfg(feature = "ngx-vulkan")]
use crate::{Context, Session, SessionOptions, Status};

/// A thread-confined DLSSD feature owning six inputs and a separate HDR output.
/// Recreate the session on resize or quality changes.
#[cfg(feature = "ngx-vulkan")]
#[must_use]
pub struct RayReconstruction(Session);

#[cfg(feature = "ngx-vulkan")]
impl RayReconstruction {
    /// Initialize RR on a device created for Ray Reconstruction.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Unavailable`] for missing support, [`Error::InvalidInput`]
    /// for mismatched devices or invalid options, or native/GPU setup errors.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        options: SessionOptions,
    ) -> Result<Self> {
        Session::reconstruction(device, queue, options).map(Self)
    }

    /// Shared runtime retained by the feature.
    pub fn context(&self) -> &Context {
        self.0.context()
    }

    /// SDK-selected render size, output size and successful evaluation count.
    pub fn status(&self) -> &Status {
        self.0.status()
    }

    /// The reset flag submitted to DLSSD on the most recent successful frame.
    /// Returns `None` before the first evaluation or after a native/GPU failure.
    pub fn last_reset(&self) -> Option<bool> {
        self.0.last_rr_reset()
    }

    /// Render-sized linear HDR color (unit pre-exposure, automatic exposure),
    /// R32F hardware depth (near 0, far 1), RG16F current-to-previous motion
    /// in render pixels excluding jitter, diffuse albedo, specular albedo and
    /// world normals with roughness in alpha. All other formats are RGBA16F.
    /// Submit producers on the context queue before evaluation.
    pub fn inputs(&self) -> [&wgpu::TextureView; 6] {
        self.0.reconstruction_inputs()
    }

    /// Reconstructed linear RGBA16F HDR output view.
    pub fn output(&self) -> &wgpu::TextureView {
        self.0.output()
    }

    /// Staging texture for copies or readback.
    pub fn output_texture(&self) -> &wgpu::Texture {
        self.0.output_texture()
    }

    /// Reconstruct and wait for completion. The first frame always resets history.
    ///
    /// # Errors
    ///
    /// Rejects invalid constants and destroyed staging resources. A native/GPU
    /// failure poisons the session and subsequent evaluations return the error.
    pub fn evaluate(&mut self, frame: ReconstructionFrame) -> Result<()> {
        frame.validate()?;
        self.0.evaluate_reconstruction(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_camera_and_temporal_data() {
        let identity = std::array::from_fn(|i| if i % 5 == 0 { 1. } else { 0. });
        let mut inputs = ReconstructionFrame {
            frame: Frame::default(),
            world_to_view: identity,
            view_to_clip: identity,
        };
        inputs.validate().unwrap();
        inputs.view_to_clip[3] = f32::NAN;
        assert!(inputs.validate().is_err());
        inputs.view_to_clip = identity;
        inputs.world_to_view = [0.; 16];
        assert!(inputs.validate().is_err());
        inputs.world_to_view = identity;
        inputs.frame.delta_ms = 0.;
        assert!(inputs.validate().is_err());
    }
}
