//! Desktop material streaming. External streams always keep their own bindings.

use super::{LocalBounds, SceneUploads, address, screen_fraction, world_sphere};
use crate::error::{Error, Result, ensure};
use crate::{GpuRenderer, RenderStats};
use engine_project::content::Texture;
use engine_project::rendering3d::SceneRenderFrame;
use engine_render_pipeline::{GpuContext, GpuTexture, ViewData, frustum_planes};
use glam::{Mat4, Vec4};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

mod cache;
pub(super) use cache::Cache;
use cache::{Backend, Request};

/// Material texture payloads in the most recent 3D view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextureResidencyStats {
    /// Allocated RGBA8 bytes including incomplete replacements and outstanding retirements.
    pub committed_bytes: usize,
    /// Bytes held for retired textures until their submissions complete.
    pub retiring_bytes: usize,
    /// Bytes queued in this view.
    pub uploaded_bytes: usize,
    /// New GPU texture allocations in this view.
    pub allocations: usize,
    /// Distinct textures sampling their base level.
    pub sharp: usize,
    /// Distinct textures sampling their fallback mip.
    pub coarse: usize,
}

impl GpuRenderer {
    /// Opt into coarse and high-detail material textures before the first scene.
    /// Budgets cover sampled 3D material storage and RGBA8 transfer per rendered view.
    ///
    /// # Errors
    ///
    /// Returns an error for zero budgets, repeated setup or an existing 3D pipeline.
    pub fn enable_texture_streaming(
        &mut self,
        resident_bytes: usize,
        upload_bytes: usize,
    ) -> Result<()> {
        ensure!(
            self.scene.is_none() && self.uploads.residency.is_none(),
            "enable texture streaming once before 3D rendering"
        );
        self.uploads.residency = Some(Cache::new(resident_bytes, upload_bytes)?);
        Ok(())
    }

    /// Mip bound for this material snapshot in the most recent 3D view.
    /// Returns None for an absent source or an externally managed stream.
    pub fn material_mip(&self, source: &Arc<Texture>) -> Option<u32> {
        let key = address(source);
        match &self.uploads.residency {
            Some(cache) => cache.mip(key),
            None => self.uploads.textures.contains_key(&key).then_some(0),
        }
    }

    /// Read streaming counters. The default eager path returns None.
    pub fn texture_residency(&self) -> Option<TextureResidencyStats> {
        self.uploads.residency.as_ref().map(|cache| cache.stats)
    }
}

fn detail_priority(view: &ViewData, planes: &[Vec4; 6], model: Mat4, bounds: LocalBounds) -> f32 {
    // Test the transformed box. A thin panel behind the eye can still have a
    // bounding sphere that contains the camera and would win every close-up.
    let (min, max) = bounds;
    let midpoint = (min + max) * 0.5;
    let extent = (max - min) * 0.5;
    let transpose = model.transpose();
    for plane in planes {
        let local = transpose * *plane;
        let normal = local.truncate();
        if normal.dot(midpoint) + local.w + normal.abs().dot(extent) < 0.0 {
            return 0.0;
        }
    }
    let (center, radius) = world_sphere(bounds, &model);
    screen_fraction(&view.clip_from_view, view.camera_position(), center, radius)
}

impl SceneUploads {
    pub(super) fn stream_materials(
        &mut self,
        gpu: &GpuContext,
        frame: &SceneRenderFrame,
        view: &ViewData,
        bindings: &mut HashMap<usize, Arc<GpuTexture>>,
        stats: &mut RenderStats,
    ) -> Result<()> {
        let planes = frustum_planes(view.clip_from_world());
        let mut requests = Vec::new();
        for draw in &frame.meshes {
            let fraction = self.bounds_of(&draw.mesh).map_or(0.0, |bounds| {
                let model = Mat4::from_cols_array_2d(&draw.model);
                detail_priority(view, &planes, model, bounds)
            });
            let maps = [
                &draw.texture,
                &draw.normal_texture,
                &draw.metallic_roughness_texture,
            ];
            for source in maps.into_iter().flatten() {
                if !bindings.contains_key(&address(source)) {
                    requests.push(Request { source, fraction });
                }
            }
        }
        let Some(cache) = self.residency.as_mut() else {
            return Ok(());
        };
        gpu.device
            .poll(wgpu::PollType::Poll)
            .map_err(Error::external)?;
        cache.update(gpu, &mut requests)?;
        for request in requests {
            let key = address(request.source);
            bindings.insert(key, cache.selected(key).clone());
        }
        stats.texture_uploads += cache.writes;
        stats.cached_textures += cache.stats.coarse + cache.stats.sharp;
        Ok(())
    }
}

impl Backend for GpuContext {
    type Image = Arc<GpuTexture>;

    fn allocate(&self, size: [u32; 2]) -> Result<Self::Image> {
        Ok(GpuTexture::new(&self.device, "material mip", size)?)
    }

    fn write(&self, image: &Self::Image, row: u32, data: &[u8]) -> Result<()> {
        Ok(image.write_rows(&self.queue, row, data)?)
    }

    fn release(&self, image: Self::Image) {
        // A previous view may still cache a bind group for this obsolete ID.
        image.texture.destroy();
    }

    fn drain(&self) -> Result<()> {
        self.wait_idle().map_err(Error::external)
    }

    fn fence(&self) -> Arc<AtomicBool> {
        // Flush writes even if a previous render failed before submitting its draw.
        self.queue.submit([]);
        let done = Arc::new(AtomicBool::new(false));
        let signal = done.clone();
        self.queue
            .on_submitted_work_done(move || signal.store(true, Ordering::Release));
        done
    }
}
