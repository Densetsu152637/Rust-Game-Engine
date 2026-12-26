//! Window surfaces: the present mode setting and [`WindowSurface`], which presents from the
//! main thread.
use crate::error::{Error, Result, bail};
use crate::hdr::{HdrRequest, HdrStatus};
use crate::{DlssConfig, GpuRenderer, GpuRequirements, RenderLimits, RenderStats, WgpuOptions};
use engine_core::bevy_ecs::world::World;
use engine_project::runtime::RenderFrame;
use std::sync::Arc;
use winit::window::Window;

mod parts;
mod swapchain;

pub(crate) use parts::RendererParts;
use parts::{choose_surface_mode, configure_checked, sdr_surface};
pub(crate) use swapchain::{SurfaceOwner, Swapchain};

/// Insert this resource in the simulation world to change VSync on the next
/// desktop redraw. Removing it restores FIFO. A nonblank [`PRESENT_MODE_ENV_VAR`]
/// read when the window opens takes precedence.
#[derive(bevy_ecs::prelude::Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PresentModeSetting {
    /// Wait for vertical blank.
    #[default]
    Fifo,
    /// Keep the latest frame for vertical blank, falling back to FIFO.
    Mailbox,
    /// Allow tearing when supported, falling back to FIFO.
    Immediate,
    /// Let wgpu choose an uncapped mode when available.
    AutoNoVsync,
}

impl PresentModeSetting {
    /// Read the current preference without changing the simulation world.
    pub(crate) fn from_world(world: &World) -> Self {
        world.get_resource::<Self>().copied().unwrap_or_default()
    }

    fn supported(self, modes: &[wgpu::PresentMode]) -> wgpu::PresentMode {
        use wgpu::PresentMode;
        match self {
            Self::AutoNoVsync => PresentMode::AutoNoVsync,
            Self::Mailbox if modes.contains(&PresentMode::Mailbox) => PresentMode::Mailbox,
            Self::Immediate if modes.contains(&PresentMode::Immediate) => PresentMode::Immediate,
            Self::Fifo | Self::Mailbox | Self::Immediate => PresentMode::Fifo,
        }
    }
}

/// Environment variable that selects the swapchain present mode of window
/// surfaces: `fifo` (vsync, the default), `mailbox`, `immediate` or `auto`
/// (the platform's lowest-latency mode, without vsync). Mailbox, immediate and
/// auto let presentation run faster than the display, which is how to measure
/// uncapped frame rates on a 60 Hz screen; a mode the surface does not support
/// falls back to `fifo`.
pub const PRESENT_MODE_ENV_VAR: &str = "ENGINE_PRESENT_MODE";

/// Pick the present mode for `value` (the content of [`PRESENT_MODE_ENV_VAR`],
/// unset or blank meaning vsync) among the modes the surface `supported`.
/// Unknown values are an error listing the accepted ones.
///
/// # Errors
///
/// Returns an error for an unknown value.
pub fn resolve_present_mode(
    value: Option<&str>,
    supported: &[wgpu::PresentMode],
) -> Result<wgpu::PresentMode> {
    let setting = mode_override(value)?.unwrap_or_default();
    Ok(setting.supported(supported))
}

fn mode_override(value: Option<&str>) -> Result<Option<PresentModeSetting>> {
    Ok(
        match value.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            None | Some("") => None,
            Some("fifo" | "vsync") => Some(PresentModeSetting::Fifo),
            Some("mailbox") => Some(PresentModeSetting::Mailbox),
            Some("immediate") => Some(PresentModeSetting::Immediate),
            Some("auto" | "novsync") => Some(PresentModeSetting::AutoNoVsync),
            Some(other) => bail!(
                "{PRESENT_MODE_ENV_VAR}={other:?} is not a present mode; \
             expected fifo, mailbox, immediate or auto"
            ),
        },
    )
}

/// Reusable native surface host for games and the editor. Create on the winit
/// event-loop thread after `resumed`; no platform `any_thread` override is used.
/// The surface owns an Arc to its window, so handles outlive all GPU references.
pub struct WindowSurface {
    /// The presented window.
    pub window: Arc<Window>,
    /// The renderer drawing into it.
    pub renderer: GpuRenderer,
    pub(crate) swapchain: Swapchain,
    hdr_request: HdrRequest,
}

impl WindowSurface {
    /// Create the surface and renderer of `window` with default GPU requirements.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::with_ray_tracing`].
    pub async fn new(window: Arc<Window>, limits: RenderLimits) -> Result<Self> {
        Self::with_requirements(window, limits, GpuRequirements::default()).await
    }

    /// [`Self::new`] with explicit GPU requirements.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::with_ray_tracing`].
    pub async fn with_requirements(
        window: Arc<Window>,
        limits: RenderLimits,
        requirements: GpuRequirements,
    ) -> Result<Self> {
        let options = WgpuOptions {
            requirements,
            ..Default::default()
        };
        Self::with_options(window, limits, options).await
    }

    /// Like [`Self::with_requirements`] with an explicit wgpu graphics API
    /// selection (`options.backends`), power preference and requirements.
    /// `options.frames_in_flight` is replaced by `limits.max_frames_in_flight`.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::with_ray_tracing`].
    pub async fn with_options(
        window: Arc<Window>,
        limits: RenderLimits,
        options: WgpuOptions,
    ) -> Result<Self> {
        Self::with_upscaler(
            window,
            limits,
            options,
            &DlssConfig::default(),
            crate::DlssRequest::NONE,
        )
        .await
    }

    /// [`Self::with_options`] that, for a DLSS `request`, first attempts a
    /// DLSS-capable device ([`crate::request_upscaler_gpu`]). The renderer
    /// records whether DLSS can run and why not.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::with_ray_tracing`].
    pub async fn with_upscaler(
        window: Arc<Window>,
        limits: RenderLimits,
        options: WgpuOptions,
        dlss: &DlssConfig,
        request: crate::DlssRequest,
    ) -> Result<Self> {
        Self::with_ray_tracing(window, limits, options, dlss, request, None).await
    }

    /// [`Self::with_upscaler`] that also adds the `engine-render-rt` device
    /// request when `frame` (the first frame) enables a `RayTracing` effect
    /// on its camera ([`crate::prepare_ray_tracing`]).
    ///
    /// # Errors
    ///
    /// Returns an error if the surface or device cannot be created, the surface has no
    /// supported configuration, the HDR or present mode environment values are invalid, or
    /// building the renderer fails.
    pub async fn with_ray_tracing(
        window: Arc<Window>,
        limits: RenderLimits,
        options: WgpuOptions,
        dlss: &DlssConfig,
        request: crate::DlssRequest,
        frame: Option<&engine_project::rendering3d::SceneRenderFrame>,
    ) -> Result<Self> {
        let parts = RendererParts::request(&window, limits, options, dlss, request, frame).await?;
        let hdr_request = parts.hdr_request;
        let (renderer, swapchain) = parts.build()?;
        Ok(Self {
            window,
            renderer,
            swapchain,
            hdr_request,
        })
    }

    /// Resize the surface and renderer. A zero side suspends presentation.
    ///
    /// # Errors
    ///
    /// Returns an error if the renderer rejects the size or the GPU reports a failure.
    pub fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.swapchain.resize(&mut self.renderer, width, height)
    }

    /// Requested versus active HDR output of this window.
    pub fn hdr_status(&self) -> &HdrStatus {
        self.renderer.hdr_status()
    }

    /// Request HDR output (or switch it off) and reconfigure the surface.
    /// Also the way to re-run the capability selection after the operating
    /// system toggled HDR. A request the surface cannot honour keeps the SDR
    /// path and says why in [`Self::hdr_status`].
    ///
    /// # Errors
    ///
    /// Returns an error if waiting for the GPU, enabling the HDR output or the GPU fails.
    pub fn set_hdr_request(&mut self, request: HdrRequest) -> Result<()> {
        let caps = self
            .swapchain
            .surface()
            .get_capabilities(&self.renderer.gpu.adapter);
        let display = self
            .swapchain
            .surface()
            .display_hdr_info(&self.renderer.gpu.adapter);
        self.renderer.gpu.wait_idle().map_err(Error::external)?;
        let mut config = self.swapchain.config().clone();
        let (mut hdr, mut status) = choose_surface_mode(&request, &caps, &display, &mut config);
        if hdr.is_some()
            && let Err(error) =
                configure_checked(&self.renderer.gpu, self.swapchain.surface(), &config)
        {
            hdr = None;
            status = sdr_surface(
                &request,
                &caps,
                &mut config,
                Some(format!("configuring the HDR surface failed: {error}")),
            );
        }
        if hdr.is_none() {
            self.swapchain
                .surface()
                .configure(&self.renderer.gpu.device, &config);
        }
        self.renderer.disable_hdr_output();
        // The renderer's presented format follows the surface.
        self.renderer.set_target_format(config.format);
        match hdr {
            Some((_, settings)) => self.renderer.enable_hdr_output(settings, status)?,
            None => self.renderer.note_hdr_fallback(status),
        }
        self.swapchain.set_config(config);
        self.hdr_request = request;
        self.renderer.gpu.check_errors().map_err(Error::external)
    }

    /// The request the window was created with (from the environment) or last
    /// set.
    pub fn hdr_request(&self) -> &HdrRequest {
        &self.hdr_request
    }

    /// Change presentation between frames. The startup environment override and
    /// surface capabilities determine the effective mode returned.
    ///
    /// # Errors
    ///
    /// Returns an error if the GPU reports a reconfiguration failure.
    pub fn set_present_mode(&mut self, mode: PresentModeSetting) -> Result<wgpu::PresentMode> {
        self.swapchain.set_present_mode(&self.renderer.gpu, mode)?;
        Ok(self.swapchain.present_mode())
    }

    /// Whether the window currently has a zero side, so nothing is presented.
    pub fn is_suspended(&self) -> bool {
        self.swapchain.is_suspended()
    }

    /// Timeout skips a frame; lost/outdated surfaces reconfigure and retry on the
    /// next redraw. Out-of-memory and device errors propagate to the owner.
    ///
    /// # Errors
    ///
    /// Returns the errors of [`Self::present_scene`].
    ///
    /// # Panics
    ///
    /// Only if an internal invariant is broken; see [`Self::present_scene`].
    pub fn present(
        &mut self,
        frame: &RenderFrame,
        world: Option<&World>,
    ) -> Result<Option<RenderStats>> {
        self.present_scene(&frame.clone().into(), world)
    }

    /// Present one real frame. With DLSS Frame Generation active, the
    /// generated frames are presented first, in order, each on its own
    /// swapchain image, then the real frame, paced evenly over the recent
    /// real-frame interval ([`crate::presentation_offsets`]). Returns `None`
    /// when the real frame was not presented (suspended, occluded, lost).
    ///
    /// # Errors
    ///
    /// Returns an error if rendering fails or the surface or device reports a failure.
    ///
    /// # Panics
    ///
    /// Only if an internal invariant is broken; see [`GpuRenderer::render_generated_with_world`]
    /// and [`GpuRenderer::render_scene_without_generation`].
    pub fn present_scene(
        &mut self,
        frame: &engine_project::rendering3d::SceneRenderFrame,
        world: Option<&World>,
    ) -> Result<Option<RenderStats>> {
        self.swapchain
            .present_scene(&mut self.renderer, &self.window, frame, world)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::PresentMode::*;

    #[test]
    fn unset_blank_and_vsync_values_use_fifo() {
        for value in [None, Some(""), Some("  "), Some("fifo"), Some("VSync")] {
            assert_eq!(resolve_present_mode(value, &[Fifo, Mailbox]).unwrap(), Fifo);
        }
    }

    #[test]
    fn named_modes_are_used_when_the_surface_supports_them() {
        let supported = [Fifo, Mailbox, Immediate];
        assert_eq!(
            resolve_present_mode(Some("Mailbox"), &supported).unwrap(),
            Mailbox
        );
        assert_eq!(
            resolve_present_mode(Some(" immediate "), &supported).unwrap(),
            Immediate
        );
        assert_eq!(
            resolve_present_mode(Some("auto"), &[Fifo]).unwrap(),
            AutoNoVsync
        );
    }

    #[test]
    fn an_unsupported_mode_falls_back_to_fifo() {
        assert_eq!(
            resolve_present_mode(Some("mailbox"), &[Fifo]).unwrap(),
            Fifo
        );
        assert_eq!(
            resolve_present_mode(Some("immediate"), &[Fifo, Mailbox]).unwrap(),
            Fifo
        );
    }

    #[test]
    fn unknown_values_name_the_variable_and_the_accepted_modes() {
        let error = resolve_present_mode(Some("turbo"), &[Fifo])
            .unwrap_err()
            .to_string();
        assert!(error.contains(PRESENT_MODE_ENV_VAR), "{error}");
        assert!(
            error.contains("fifo, mailbox, immediate or auto"),
            "{error}"
        );
    }
}
