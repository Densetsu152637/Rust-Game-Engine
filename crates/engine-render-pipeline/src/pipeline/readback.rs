//! Blocking readback of a view's images and exposure state.

use super::ScenePipeline;
use crate::error::{Context, Error, Result, ensure};
use crate::targets::Target;
use crate::view::ViewId;

impl ScenePipeline {
    /// Read back the final HDR colour (after post-processing, output size)
    /// of `view`'s last frame as linear RGBA `f32`, top row first.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] if the view has no frame or its final colour is
    /// host-owned, and an error if the GPU readback fails.
    pub fn read_hdr(&self, view: ViewId) -> Result<HdrImage> {
        let state = self
            .views
            .get(&view)
            .context("no frame was rendered for this view")?;
        let texture = state
            .final_hdr
            .as_ref()
            .context("the final HDR colour of this view is host-owned (upscaled by the host)")?;
        crate::readback::read_rgba16f(&self.gpu, texture)
    }

    /// The auto-exposure state of `view`'s last frame: the adapted and the
    /// target exposure value (log2 of the exposure scale) and the scale.
    /// `None` when the view never ran auto-exposure. Blocks on the GPU.
    ///
    /// # Errors
    ///
    /// Returns an error if waiting for the GPU or mapping the readback fails.
    ///
    /// # Panics
    ///
    /// If another thread panicked while holding the post-processing readback lock.
    pub fn auto_exposure(&self, view: ViewId) -> Result<Option<AutoExposureState>> {
        #[allow(clippy::expect_used)] // Invariant: no code panics while holding this lock.
        let Some(buffer) = self
            .post
            .readbacks
            .lock()
            .expect("post readbacks lock")
            .get(&view)
            .cloned()
        else {
            return Ok(None);
        };
        let slice = buffer.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            let _ = sender.send(result);
        });
        self.gpu.wait_idle().map_err(Error::external)?;
        receiver
            .recv()
            .context("auto exposure readback was not mapped")?
            .context("mapping the auto exposure readback")?;
        let values: [f32; 4] = {
            let mapped = slice.get_mapped_range().map_err(|error| Error::Readback {
                what: "auto exposure",
                error,
            })?;
            bytemuck::pod_read_unaligned(&mapped[..16])
        };
        buffer.unmap();
        Ok((values[3] > 0.5).then_some(AutoExposureState {
            scale: values[0],
            ev: values[1],
            target_ev: values[2],
        }))
    }

    /// Read back the motion vectors (`xy`, render pixels) of `view`'s last
    /// frame; an error when no feature or host needed motion.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] if the view has no frame or no motion vectors, and
    /// an error if the GPU readback fails.
    pub fn read_motion(&self, view: ViewId) -> Result<HdrImage> {
        let targets = self
            .targets(view)
            .context("no frame was rendered for this view")?;
        let motion = targets
            .motion
            .as_ref()
            .context("this view produced no motion vectors")?;
        crate::readback::read_rgba16f(&self.gpu, &motion.texture)
    }

    /// Read back the world normals of `view`'s last frame; an error when no
    /// running feature needed normals.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] if the view has no frame or no normals, and an error
    /// if the GPU readback fails.
    pub fn read_normals(&self, view: ViewId) -> Result<HdrImage> {
        let targets = self
            .targets(view)
            .context("no frame was rendered for this view")?;
        let normals = targets
            .normals
            .as_ref()
            .context("this view produced no normals")?;
        crate::readback::read_rgba16f(&self.gpu, &normals.texture)
    }

    /// Read back the surface material of `view`'s last frame as
    /// `[normal_roughness, f0_coverage, fallback_specular]`; an error when
    /// `engine.ssr` did not run in that frame.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Missing`] if the view has no frame or no surface material, and
    /// an error if the GPU readback fails.
    pub fn read_surface_material(&self, view: ViewId) -> Result<[HdrImage; 3]> {
        let targets = self
            .targets(view)
            .context("no frame was rendered for this view")?;
        let surface = targets
            .surface_material
            .as_ref()
            .context("this view produced no surface material")?;
        let [normal, f0, fallback] = surface.targets();
        let read = |target: &Target| crate::readback::read_rgba16f(&self.gpu, &target.texture);
        Ok([read(normal)?, read(f0)?, read(fallback)?])
    }

    /// Read back render-size scene HDR colour (before upscale/post).
    ///
    /// # Errors
    ///
    /// Returns [`Error::Invalid`] if the last scene attempt did not commit readable
    /// colour, [`Error::Missing`] if the view has no frame, and an error if the GPU
    /// readback fails.
    ///
    /// # Panics
    ///
    /// Only if the pipeline selected a scene scratch image it never allocated.
    pub fn read_scene_hdr(&self, view: ViewId) -> Result<HdrImage> {
        let state = self
            .views
            .get(&view)
            .context("no frame was rendered for this view")?;
        ensure!(
            state.scene_readable,
            "the last scene attempt did not commit readable colour"
        );
        let targets = state
            .targets
            .as_ref()
            .context("no frame was rendered for this view")?;
        let index = state.scene_index;
        crate::readback::read_rgba16f(&self.gpu, &targets.scene_color(index).texture)
    }
}

/// Auto-exposure of one view: `scale = 2^ev`, adapted toward `target_ev`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AutoExposureState {
    /// Exposure scale.
    pub scale: f32,
    /// Adapted exposure value.
    pub ev: f32,
    /// Exposure value the adaptation moves toward.
    pub target_ev: f32,
}

/// Linear RGBA `f32` pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct HdrImage {
    /// Width and height in pixels.
    pub size: [u32; 2],
    /// Row-major pixels, top row first.
    pub pixels: Vec<[f32; 4]>,
}

impl HdrImage {
    /// The pixel at column `x`, row `y`.
    ///
    /// # Panics
    ///
    /// If the computed index is outside the image.
    pub fn pixel(&self, x: u32, y: u32) -> [f32; 4] {
        self.pixels[(y * self.size[0] + x) as usize]
    }
}
