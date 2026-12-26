//! The backend-neutral sprite renderer.
//!
//! [`SpriteRenderer`] turns an engine [`RenderFrame`] into neutral draw commands
//! and submits them through a [`RenderDevice`], so any [`RenderBackend`]
//! (wgpu or the recording backend) renders the same pixels.

mod build;
mod lighting;
#[cfg(test)]
mod tests;
mod validate;

use super::cache::ResourceCache;
use super::{RenderLimits, RenderStats};
use crate::error::{Context, Result, ensure};
use crate::{PixelRect as CameraRect, SceneFraming};
use engine_project::runtime::RenderFrame;
use engine_render::{
    DeviceConfig, FrameDesc, FrameOutcome, PixelRect, RenderBackend, RenderCommandBuffer,
    RenderDevice, RenderTarget, ShaderHandle, ShaderResource, ShaderSource, UniformSlot,
};
use std::collections::BTreeMap;

/// The sprite shader shipped with the engine.
pub const TEXTURED_WGSL: &str = include_str!("../textured.wgsl");

/// Where the shader reads the camera matrix: `@group(0) @binding(0)`.
const CAMERA_SLOT: UniformSlot = UniformSlot::new(0, 0);

/// Check the limits a renderer is built with.
pub(crate) fn validate_limits(limits: &RenderLimits) -> Result<()> {
    ensure!(
        (1..=8).contains(&limits.max_frames_in_flight),
        "frame limit must be 1..=8"
    );
    ensure!(limits.max_draws > 0, "draw limit must be positive");
    Ok(())
}

pub(crate) fn add_stats(stats: &mut RenderStats, overlay: RenderStats) {
    stats.draws += overlay.draws;
    stats.batches += overlay.batches;
    stats.mesh_uploads += overlay.mesh_uploads;
    stats.texture_uploads += overlay.texture_uploads;
    stats.cached_meshes += overlay.cached_meshes;
    stats.cached_textures += overlay.cached_textures;
}

/// A frame converted into neutral commands, ready to submit.
pub(crate) struct BuiltFrame {
    /// The recorded draws.
    pub commands: RenderCommandBuffer,
    /// Counters of the frame.
    pub stats: RenderStats,
    /// The camera viewport.
    pub viewport: PixelRect,
    /// Overlay items in painter order.
    pub painter: Vec<engine_render_pipeline::OverlayItem>,
}

impl BuiltFrame {
    /// The frame description rendering into `target` with this viewport.
    pub fn desc(&self, target: RenderTarget) -> FrameDesc {
        let mut desc = FrameDesc::new(target);
        desc.viewport = Some(self.viewport);
        desc
    }
}

/// Renders sprite/text/UI frames on any backend.
///
/// CPU assets are immutable `Arc` snapshots: retaining the same `Arc` means
/// unchanged; publish a new `Arc` for edits. The next frame of a CPU-upload
/// texture stream is a new `Arc` too, written into the stream's texture. GPU resources retain the `Arc` to
/// prevent address reuse and are retired after their last frame reference.
pub struct SpriteRenderer<B: RenderBackend = Box<dyn RenderBackend>> {
    device: RenderDevice<B>,
    limits: RenderLimits,
    shader: ShaderHandle,
    cache: ResourceCache,
    materials: super::material2d::Materials2d,
    surface_size: (u32, u32),
    pub(super) scene_framing: SceneFraming,
    lighting_limits: wgpu::Limits,
}

impl<B: RenderBackend> SpriteRenderer<B> {
    /// Initialize `backend` (its `max_frames_in_flight` request comes from
    /// `limits`) and create the sprite shader.
    ///
    /// # Errors
    ///
    /// Returns an error if `limits` are invalid, or the device or sprite shader cannot be
    /// created.
    pub fn new(backend: B, limits: RenderLimits) -> Result<Self> {
        validate_limits(&limits)?;
        let mut device = RenderDevice::new(
            backend,
            DeviceConfig {
                frames_in_flight: limits.max_frames_in_flight as u32,
            },
        )?;
        let shader = device.create_shader(ShaderResource::new(
            "textured mesh",
            ShaderSource::wgsl(TEXTURED_WGSL),
        ))?;
        Ok(Self {
            device,
            limits,
            shader,
            cache: ResourceCache::default(),
            materials: Default::default(),
            surface_size: (0, 0),
            scene_framing: SceneFraming::default(),
            lighting_limits: wgpu::Limits::default(),
        })
    }

    /// The render device.
    pub fn device(&self) -> &RenderDevice<B> {
        &self.device
    }

    /// The render device, mutably.
    pub fn device_mut(&mut self) -> &mut RenderDevice<B> {
        &mut self.device
    }

    /// The limits this renderer enforces.
    pub fn limits(&self) -> RenderLimits {
        self.limits
    }

    /// Size of the presentation surface, `(0, 0)` until known.
    pub fn surface_size(&self) -> (u32, u32) {
        self.surface_size
    }

    /// Record the surface size without touching the backend (for backends that
    /// already created the surface at this size).
    pub fn set_surface_size(&mut self, size: (u32, u32)) {
        self.surface_size = size;
    }
    pub(crate) fn set_lighting_limits(&mut self, limits: wgpu::Limits) {
        self.lighting_limits = limits;
    }

    /// Resize the presentation surface. Zero is a suspended surface, not a size.
    ///
    /// # Errors
    ///
    /// Returns an error if a side is zero or the device fails to resize.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        ensure!(
            width > 0 && height > 0,
            "zero size is a suspended surface, not a render target"
        );
        self.device.resize(width, height)?;
        self.surface_size = (width, height);
        Ok(())
    }

    /// Render `frame` to `target`. Returns `None` when the backend skipped the
    /// frame (minimized, occluded, swapchain out of date, acquire timeout).
    /// Invalid CPU data fails before changing cached resources or submitting
    /// partial draws.
    ///
    /// # Errors
    ///
    /// Returns an error if the target was destroyed or is zero-sized, the frame data is
    /// invalid, or submission fails.
    pub fn render(
        &mut self,
        frame: &RenderFrame,
        target: RenderTarget,
    ) -> Result<Option<RenderStats>> {
        let size = match target {
            RenderTarget::Surface => self.surface_size,
            RenderTarget::Offscreen(handle) => self
                .device
                .target_size(handle)
                .context("render target was destroyed")?,
        };
        ensure!(
            size.0 > 0 && size.1 > 0,
            "render target must be nonzero (surface size unknown?)"
        );
        let built = self.build(frame, size)?;
        let desc = built.desc(target);
        match self.device.submit(desc, built.commands)? {
            FrameOutcome::Rendered(_) => Ok(Some(built.stats)),
            FrameOutcome::Skipped(_) => Ok(None),
        }
    }

    /// Validate a whole scene frame (3D meshes and materials included) and
    /// draw its sprites/UI with their materials. The 3D scene itself renders
    /// only through the wgpu render pipeline ([`crate::GpuRenderer`]); on
    /// other backends it is validated but not drawn.
    ///
    /// # Errors
    ///
    /// Returns an error if the target was destroyed or is zero-sized, the frame is invalid,
    /// or submission fails.
    pub fn render_scene(
        &mut self,
        frame: &engine_project::rendering3d::SceneRenderFrame,
        target: RenderTarget,
    ) -> Result<Option<RenderStats>> {
        let size = self.target_size(target)?;
        self.validate_scene(frame, size)?;
        let overlay = self.build_overlay(frame, size)?;
        let desc = overlay.desc(target);
        match self.device.submit(desc, overlay.commands)? {
            FrameOutcome::Rendered(_) => Ok(Some(overlay.stats)),
            FrameOutcome::Skipped(_) => Ok(None),
        }
    }

    /// The sprites/UI of `frame` with their materials for a target of `size`.
    pub(crate) fn build_overlay(
        &mut self,
        frame: &engine_project::rendering3d::SceneRenderFrame,
        size: (u32, u32),
    ) -> Result<BuiltFrame> {
        let built = self.build_with_materials(
            &frame.sprites,
            size,
            &frame.materials2d,
            frame.lighting2d.as_ref(),
            &frame.streams,
        )?;
        self.materials
            .retire(&mut self.device, &frame.materials2d)?;
        let empty = BTreeMap::new();
        self.materials.retire_lit(
            &mut self.device,
            frame
                .lighting2d
                .as_ref()
                .map(|lit| &lit.materials)
                .unwrap_or(&empty),
        )?;
        Ok(built)
    }

    /// Handle of a cached sprite texture uploaded from `texture`.
    pub(crate) fn texture_handle(
        &self,
        texture: &std::sync::Arc<engine_project::content::Texture>,
    ) -> Option<engine_render::TextureHandle> {
        self.cache.texture_handle(texture)
    }

    /// Physical output rectangle shared by all 3D rendering paths.
    pub(crate) fn scene_viewport(
        &self,
        frame: &engine_project::rendering3d::SceneRenderFrame,
        size: (u32, u32),
    ) -> Result<CameraRect> {
        let (_, viewport) = self
            .scene_framing
            .fit(&frame.sprites.camera, size.0, size.1)?;
        Ok(viewport)
    }

    /// Submit commands built for this device. `false` when the backend
    /// skipped the frame.
    pub(crate) fn submit(
        &mut self,
        desc: FrameDesc,
        commands: RenderCommandBuffer,
    ) -> Result<bool> {
        Ok(matches!(
            self.device.submit(desc, commands)?,
            FrameOutcome::Rendered(_)
        ))
    }

    fn target_size(&self, target: RenderTarget) -> Result<(u32, u32)> {
        let size = match target {
            RenderTarget::Surface => self.surface_size,
            RenderTarget::Offscreen(handle) => self
                .device
                .target_size(handle)
                .context("render target was destroyed")?,
        };
        ensure!(size.0 > 0 && size.1 > 0, "render target must be nonzero");
        Ok(size)
    }

    /// Wait for the GPU, retire every cached resource and shut the device down.
    /// Safe to call twice; dropping the renderer does the same without reporting.
    ///
    /// # Errors
    ///
    /// Returns an error if the device fails to shut down.
    pub fn shutdown(&mut self) -> Result<()> {
        self.cache.clear(&mut self.device).ok();
        self.device.shutdown()?;
        Ok(())
    }
}
