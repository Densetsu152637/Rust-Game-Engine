//! Opening a window's surface and GPU device on the main thread, and building the renderer
//! from them on the thread that will use it.
use super::{PRESENT_MODE_ENV_VAR, mode_override, swapchain::Swapchain};
use crate::error::{Context, Result};
use crate::hdr::{HdrChoice, HdrRequest, HdrSelection, HdrStatus};
use crate::{
    DlssConfig, GpuContext, GpuRenderer, RenderLimits, RenderTargetInfo, UpscalerDevice,
    WgpuOptions,
};
use std::sync::Arc;
use winit::window::Window;

pub(super) type HdrMode = Option<(HdrChoice, engine_render_pipeline::HdrOutputSettings)>;

/// Pick the surface format and colour space for `request` and write them into
/// `config`: the HDR configuration when [`crate::select_hdr_surface`] allows
/// it, otherwise the first sRGB format with `Auto` colour space (the SDR
/// path, unchanged). Returns the HDR choice (with the output settings) when
/// HDR is selected and the status describing the outcome.
pub(super) fn choose_surface_mode(
    request: &HdrRequest,
    caps: &wgpu::SurfaceCapabilities,
    display: &wgpu::DisplayHdrInfo,
    config: &mut wgpu::SurfaceConfiguration,
) -> (HdrMode, HdrStatus) {
    match crate::select_hdr_surface(request, &caps.format_capabilities, display) {
        HdrSelection::Hdr(choice) => {
            config.format = choice.format;
            config.color_space = choice.color_space;
            let settings = crate::hdr::output_settings(choice, request, display);
            let status = HdrStatus::active(request, choice, &settings, display);
            (Some((choice, settings)), status)
        }
        HdrSelection::Sdr { reason } => (None, sdr_surface(request, caps, config, reason)),
    }
}

/// The SDR sRGB surface choice, with the status that records why.
pub(super) fn sdr_surface(
    request: &HdrRequest,
    caps: &wgpu::SurfaceCapabilities,
    config: &mut wgpu::SurfaceConfiguration,
    reason: Option<String>,
) -> HdrStatus {
    if let Some(format) = caps.formats.iter().find(|f| f.is_srgb()) {
        config.format = *format;
    } else if let Some(format) = caps.formats.first() {
        config.format = *format;
    }
    config.color_space = wgpu::SurfaceColorSpace::Auto;
    let space = if config.format == wgpu::TextureFormat::Rgba16Float {
        wgpu::SurfaceColorSpace::ExtendedSrgbLinear
    } else {
        wgpu::SurfaceColorSpace::Srgb
    };
    HdrStatus::sdr(request, Some(config.format), Some(space), reason)
}

/// Configure `surface` with `config` inside a validation scope; the error is
/// returned instead of becoming a fatal device error.
pub(super) fn configure_checked(
    gpu: &GpuContext,
    surface: &wgpu::Surface<'static>,
    config: &wgpu::SurfaceConfiguration,
) -> Result<(), String> {
    let scope = gpu.device.push_error_scope(wgpu::ErrorFilter::Validation);
    surface.configure(&gpu.device, config);
    match pollster::block_on(scope.pop()) {
        Some(error) => Err(error.to_string()),
        None => Ok(()),
    }
}

/// A configured surface and its device, without the renderer. It can move to the render
/// thread, which builds the renderer there: with DLSS a renderer is not `Send`.
pub(crate) struct RendererParts {
    gpu: GpuContext,
    upscaler: UpscalerDevice,
    limits: RenderLimits,
    swapchain: Swapchain,
    hdr: HdrMode,
    hdr_status: HdrStatus,
    pub(super) hdr_request: HdrRequest,
    ray_tracing: Option<std::result::Result<(), engine_render_rt::RayTracingStatus>>,
}

impl RendererParts {
    /// Create and configure the surface of `window` and its device. Call on the winit
    /// event-loop thread. The arguments are those of
    /// [`WindowSurface::with_ray_tracing`](super::WindowSurface::with_ray_tracing).
    ///
    /// # Errors
    ///
    /// Returns an error if the surface or device cannot be created, the surface has no
    /// supported configuration, or the HDR or present mode environment values are invalid.
    pub(crate) async fn request(
        window: &Arc<Window>,
        limits: RenderLimits,
        mut options: WgpuOptions,
        dlss: &DlssConfig,
        request: crate::DlssRequest,
        frame: Option<&engine_project::rendering3d::SceneRenderFrame>,
    ) -> Result<Self> {
        options.frames_in_flight = limits.max_frames_in_flight as u32;
        let open = async |instance: wgpu::Instance| -> Result<_> {
            let mut options = options.clone();
            let surface = instance
                .create_surface(window.clone())
                .context("creating window surface")?;
            let ray_tracing = match frame {
                Some(frame) => {
                    crate::prepare_ray_tracing(&instance, Some(&surface), &mut options, frame).await
                }
                None => None,
            };
            let (gpu, upscaler) =
                crate::request_upscaler_gpu(instance, Some(&surface), &options, dlss, request)
                    .await?;
            Ok((gpu, (surface, upscaler, ray_tracing)))
        };
        let (gpu, (surface, upscaler, ray_tracing)) = GpuContext::open_with(&options, open).await?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1))
            .context("surface has no supported configuration")?;
        let caps = surface.get_capabilities(&gpu.adapter);
        let display = surface.display_hdr_info(&gpu.adapter);
        let hdr_request = HdrRequest::from_env()?;
        let forced = mode_override(std::env::var(PRESENT_MODE_ENV_VAR).ok().as_deref())?;
        config.present_mode = forced.unwrap_or_default().supported(&caps.present_modes);
        config.desired_maximum_frame_latency = limits.max_frames_in_flight as u32;
        let (mut hdr, mut hdr_status) =
            choose_surface_mode(&hdr_request, &caps, &display, &mut config);
        if hdr.is_some()
            && let Err(error) = configure_checked(&gpu, &surface, &config)
        {
            // The capabilities promised it; the driver disagreed. Stay SDR.
            hdr = None;
            hdr_status = sdr_surface(
                &hdr_request,
                &caps,
                &mut config,
                Some(format!("configuring the HDR surface failed: {error}")),
            );
        }
        if hdr.is_none() {
            surface.configure(&gpu.device, &config);
        }
        let suspended = size.width == 0 || size.height == 0;
        Ok(Self {
            gpu,
            upscaler,
            limits,
            swapchain: Swapchain::new(surface, config, suspended, forced),
            hdr,
            hdr_status,
            hdr_request,
            ray_tracing,
        })
    }

    /// The instance that creates a replacement when the surface is lost.
    pub(crate) fn instance(&self) -> &wgpu::Instance {
        &self.gpu.instance
    }

    /// Build the renderer on the calling thread, which must be the one that uses and drops it.
    ///
    /// # Errors
    ///
    /// Returns an error if building the renderer or enabling the HDR output fails.
    pub(crate) fn build(self) -> Result<(GpuRenderer, Swapchain)> {
        let config = self.swapchain.config();
        let target = RenderTargetInfo {
            width: config.width,
            height: config.height,
            format: config.format,
        };
        let mut renderer =
            GpuRenderer::with_upscaler_device(self.gpu, target, self.limits, self.upscaler)?;
        renderer.note_ray_tracing_request(self.ray_tracing);
        match self.hdr {
            Some((_, settings)) => renderer.enable_hdr_output(settings, self.hdr_status)?,
            None => renderer.note_hdr_fallback(self.hdr_status),
        }
        Ok((renderer, self.swapchain))
    }
}
