//! Auxiliary outputs of the depth-tested fluid draw.

use engine_render_pipeline::{BoxResult, FeatureContext, Target, ViewData};

/// Full render-resolution images of the nearest visible particle at each pixel.
/// Dry and occluded pixels clear to zero in every channel.
pub struct FluidSurface {
    /// R32Float, WebGPU depth in [0, 1]. Use the coverage mask to distinguish zero.
    pub depth: Target,
    /// R32Float, front-to-back chord of the winning sphere in world units.
    pub thickness: Target,
    /// RGBA8Unorm, world normal mapped from [-1, 1] to [0, 1], alpha one for wet pixels.
    pub normal: Target,
}

/// Consumer attached to [`crate::FluidFeature::with_surface`].
pub trait FluidSurfaceSink: Send + Sync + 'static {
    /// Return true to request outputs for this view.
    fn requests(&self, view: &ViewData) -> bool;

    /// Called after the fluid draw, including for an empty requested view.
    /// Encode reads before the next view reuses the images. An unsupported
    /// device or oversized request yields a reason alongside the regular proxy draw.
    ///
    /// # Errors
    ///
    /// Return a failed consumer operation to abort encoding the frame.
    fn consume(
        &mut self,
        ctx: &mut FeatureContext<'_>,
        surface: Result<&FluidSurface, &'static str>,
    ) -> BoxResult<()>;
}

pub(crate) const FORMATS: [wgpu::TextureFormat; 3] = [
    wgpu::TextureFormat::R32Float,
    wgpu::TextureFormat::R32Float,
    wgpu::TextureFormat::Rgba8Unorm,
];

pub(crate) fn supports_surface(limits: &wgpu::Limits) -> bool {
    // HDR and RGBA8 each cost eight attachment bytes under WebGPU accounting.
    limits.max_color_attachments >= 4 && limits.max_color_attachment_bytes_per_sample >= 24
}

impl FluidSurface {
    /// Storage payload in bytes, excluding driver alignment and scene attachments.
    pub fn bytes(size: [u32; 2]) -> Option<u64> {
        (u64::from(size[0]) * u64::from(size[1])).checked_mul(12)
    }

    pub(crate) fn new(device: &wgpu::Device, size: [u32; 2]) -> Self {
        let [depth, thickness, normal] = FORMATS.map(|format| {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("physics fluid surface"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            Target { texture, view }
        });
        Self {
            depth,
            thickness,
            normal,
        }
    }
}

fn attachment(
    view: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
) -> wgpu::RenderPassColorAttachment<'_> {
    wgpu::RenderPassColorAttachment {
        view,
        depth_slice: None,
        resolve_target: None,
        ops: wgpu::Operations {
            load,
            store: wgpu::StoreOp::Store,
        },
    }
}

pub(crate) fn begin_pass(
    ctx: &mut FeatureContext<'_>,
    surface: Option<&FluidSurface>,
    queries: Option<&wgpu::QuerySet>,
) -> BoxResult<wgpu::RenderPass<'static>> {
    if surface.is_none() && queries.is_none() {
        return Ok(ctx.scene_pass(crate::names::FLUID)?);
    }
    let hdr = ctx.scene_color()?.view.clone();
    let depth = ctx.depth()?.view.clone();
    let mut colors = [Some(attachment(&hdr, wgpu::LoadOp::Load)), None, None, None];
    let count = if let Some(images) = surface {
        let clear = wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT);
        colors[1] = Some(attachment(&images.depth.view, clear));
        colors[2] = Some(attachment(&images.thickness.view, clear));
        colors[3] = Some(attachment(&images.normal.view, clear));
        4
    } else {
        1
    };
    let pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(crate::names::FLUID),
        color_attachments: &colors[..count],
        depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
            view: &depth,
            depth_ops: Some(wgpu::Operations {
                load: wgpu::LoadOp::Load,
                store: wgpu::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        timestamp_writes: queries.map(|query_set| wgpu::RenderPassTimestampWrites {
            query_set,
            beginning_of_pass_write_index: Some(0),
            end_of_pass_write_index: Some(1),
        }),
        ..Default::default()
    });
    Ok(pass.forget_lifetime())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_fallback_for_limited_attachments() {
        let mut limits = wgpu::Limits::default();
        assert!(supports_surface(&limits));
        limits.max_color_attachments = 3;
        assert!(!supports_surface(&limits));
        limits.max_color_attachments = 4;
        limits.max_color_attachment_bytes_per_sample = 23;
        assert!(!supports_surface(&limits));
    }

    #[test]
    fn exact_payload_and_overflow() {
        assert_eq!(FluidSurface::bytes([640, 480]), Some(3_686_400));
        assert_eq!(FluidSurface::bytes([u32::MAX; 2]), None);
    }
}
