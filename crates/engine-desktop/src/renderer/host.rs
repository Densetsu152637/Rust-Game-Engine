//! The desktop side of the scene pipeline's host hooks: the sprite overlay,
//! external stream copies and submission into host views.

use super::{RenderStats, SpriteRenderer, sprite};
use crate::error::{Context, Result};
use crate::{GpuContext, RenderTargetInfo};
use engine_project::rendering3d::{SceneRenderFrame, TextureStreamMode};
use engine_render::{DrawCommand, RenderCommandBuffer, RenderTarget};
use engine_render_pipeline::{
    GpuTexture, HostStages, HostUpscale, OutputTarget, OverlayBatch, OverlayItem, SceneTextures,
    ViewData, ViewId, names,
};
use engine_render_post_effects::TemporalResolveSettings;
use engine_render_wgpu::WgpuBackend;
use glam::Mat4;
use std::sync::Arc;

/// How the `engine.sprites` overlay node draws a frame's 2D sprites/UI.
pub(super) enum SpriteMode {
    /// Over the composed 3D output (preserving it).
    Over(OrderedSprites),
    /// Into an empty target (2D-only frames; clears it).
    Alone(OrderedSprites),
    /// Not at all (HUD-less frame generation input, XR eyes).
    Skip,
}

pub(super) struct OrderedSprites {
    draws: Vec<DrawCommand>,
    painter: Vec<OverlayItem>,
    viewport: engine_render::PixelRect,
    stats: RenderStats,
}
impl From<sprite::BuiltFrame> for OrderedSprites {
    fn from(frame: sprite::BuiltFrame) -> Self {
        Self {
            draws: frame.commands.into_ordered(),
            painter: frame.painter,
            viewport: frame.viewport,
            stats: frame.stats,
        }
    }
}

type UpscaleHook<'a> = dyn FnMut(&GpuContext, &SceneTextures<'_>) -> Result<HostUpscale> + 'a;

/// Who owns a 3D draw's Upscale stage.
pub(super) enum UpscaleOwner<'h> {
    /// Nobody: the scene renders at output size.
    Unowned,
    /// The host upscale hook (Super Resolution, or native-size frame
    /// generation copying its inputs).
    #[cfg_attr(not(feature = "dlss"), allow(dead_code))]
    Hook(&'h mut UpscaleHook<'h>),
    /// The native temporal resolve.
    Temporal(TemporalResolveSettings),
}

/// The desktop side of the pipeline's host hooks.
pub(super) struct DesktopHost<'a, 'h> {
    pub(super) sprites: &'a mut SpriteRenderer<WgpuBackend>,
    pub(super) mode: SpriteMode,
    pub(super) stats: RenderStats,
    /// External stream textures to copy into the sprite textures standing in
    /// for them before the sprites draw.
    pub(super) stream_copies: Vec<(Arc<GpuTexture>, Arc<engine_project::content::Texture>)>,
    pub(super) upscale: Option<&'h mut UpscaleHook<'h>>,
}

impl HostStages for DesktopHost<'_, '_> {
    fn upscale(
        &mut self,
        gpu: &GpuContext,
        scene: &SceneTextures<'_>,
    ) -> engine_render_pipeline::BoxResult<HostUpscale> {
        match &mut self.upscale {
            Some(hook) => Ok(hook(gpu, scene)?),
            None => Ok(HostUpscale::NotHandled),
        }
    }

    fn overlay_items(
        &mut self,
        node: &str,
        _view: &ViewData,
    ) -> engine_render_pipeline::BoxResult<Option<Vec<OverlayItem>>> {
        if node != names::SPRITES {
            return Ok(None);
        }
        Ok(Some(match &self.mode {
            SpriteMode::Over(built) | SpriteMode::Alone(built) => built.painter.clone(),
            SpriteMode::Skip => vec![],
        }))
    }

    fn begin_overlay(
        &mut self,
        gpu: &GpuContext,
        target: &OutputTarget,
    ) -> engine_render_pipeline::BoxResult<()> {
        copy_streams(self.sprites, gpu, &self.stream_copies);
        if let SpriteMode::Alone(built) = &self.mode {
            let mut desc = engine_render::FrameDesc::new(RenderTarget::Surface);
            desc.viewport = Some(built.viewport);
            submit_to(
                self.sprites,
                &target.view,
                RenderTargetInfo {
                    width: target.size[0],
                    height: target.size[1],
                    format: target.format,
                },
                desc,
                RenderCommandBuffer::new(),
            )?;
        }
        Ok(())
    }

    fn overlay_batch(
        &mut self,
        node: &str,
        _gpu: &GpuContext,
        target: &OutputTarget,
        batch: OverlayBatch<'_>,
    ) -> engine_render_pipeline::BoxResult<()> {
        if node != names::SPRITES {
            return Ok(());
        }
        let built = match &self.mode {
            SpriteMode::Over(built) | SpriteMode::Alone(built) => built,
            SpriteMode::Skip => return Ok(()),
        };
        let mut commands = RenderCommandBuffer::new();
        for &token in batch.tokens {
            commands.record(
                built
                    .draws
                    .get(token as usize)
                    .context("sprite painter token is not in the retained frame")?
                    .clone(),
            )?;
        }
        let mut desc = engine_render::FrameDesc::new(RenderTarget::Surface);
        desc.viewport = Some(built.viewport);
        desc.preserve_color = true;
        submit_to(
            self.sprites,
            &target.view,
            RenderTargetInfo {
                width: target.size[0],
                height: target.size[1],
                format: target.format,
            },
            desc,
            commands,
        )?;
        if batch.first {
            sprite::add_stats(&mut self.stats, built.stats);
        }
        Ok(())
    }

    fn overlay(
        &mut self,
        node: &str,
        gpu: &GpuContext,
        target: &OutputTarget,
    ) -> engine_render_pipeline::BoxResult<()> {
        self.begin_overlay(gpu, target)?;
        let items = self
            .overlay_items(
                node,
                &ViewData::new(
                    ViewId::MAIN,
                    Mat4::IDENTITY,
                    Mat4::IDENTITY,
                    target.size,
                    target.size,
                )?,
            )?
            .unwrap_or_default();
        let tokens: Vec<_> = items.iter().map(|item| item.token).collect();
        self.overlay_batch(
            node,
            gpu,
            target,
            OverlayBatch {
                tokens: &tokens,
                first: true,
                last: true,
            },
        )
    }
}

/// Copy external stream textures into the sprite textures uploaded from
/// their placeholders, so sprites sample the caller-written texels.
pub(super) fn copy_streams(
    sprites: &SpriteRenderer<WgpuBackend>,
    gpu: &GpuContext,
    copies: &[(Arc<GpuTexture>, Arc<engine_project::content::Texture>)],
) {
    if copies.is_empty() {
        return;
    }
    let mut encoder = gpu.device.create_command_encoder(&Default::default());
    for (stream, placeholder) in copies {
        let destination = sprites
            .texture_handle(placeholder)
            .and_then(|handle| sprites.device().backend().texture(handle));
        if let Some(destination) = destination
            && destination.size() == stream.texture.size()
        {
            encoder.copy_texture_to_texture(
                stream.texture.as_image_copy(),
                destination.as_image_copy(),
                stream.texture.size(),
            );
        }
    }
    gpu.queue.submit([encoder.finish()]);
}

/// External stream textures with the placeholder `Arc`s sprites reference.
pub(super) fn stream_copies(
    frame: &SceneRenderFrame,
    streams: &engine_render_pipeline::TextureStreams,
) -> Vec<(Arc<GpuTexture>, Arc<engine_project::content::Texture>)> {
    frame
        .streams
        .iter()
        .filter(|s| s.mode == TextureStreamMode::External)
        .filter_map(|s| Some((streams.get(&s.name)?, s.texture.clone())))
        .collect()
}

/// Submit engine commands into a host view, always restoring the backend.
pub(super) fn submit_to(
    sprites: &mut SpriteRenderer<WgpuBackend>,
    view: &wgpu::TextureView,
    info: RenderTargetInfo,
    desc: engine_render::FrameDesc,
    commands: engine_render::RenderCommandBuffer,
) -> Result<()> {
    sprites
        .device_mut()
        .backend_mut()
        .set_external_target(view.clone(), info);
    let result = sprites.submit(desc, commands);
    sprites.device_mut().backend_mut().clear_external_target();
    result.map(drop)
}
