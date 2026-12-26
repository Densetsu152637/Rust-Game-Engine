//! Main-thread desktop hosting and the sprite renderer on wgpu.
//!
//! Layout:
//!
//! * `engine-render`: the thin backend-neutral adapter (handles, command
//!   buffer, deferred destruction) plus a deterministic recording backend for
//!   GPU-free tests.
//! * `engine-render-wgpu`: the wgpu backend and the native [`GpuContext`]; wgpu
//!   itself selects Vulkan, DX12, Metal or GL ([`WgpuBackends`]).
//! * `engine-render-pipeline`: the 3D frame graph and render extension API
//!   (render features, view data, HDR targets, light list, instancing),
//!   re-exported as [`render_pipeline`].
//! * this crate: [`SpriteRenderer`] (adapter-based), [`GpuRenderer`] (shares a
//!   [`GpuContext`], drives the render pipeline), [`WindowSurface`], and the
//!   [`run`] loop. `ENGINE_RENDER_BACKEND=primary|vulkan|dx12|metal|gl|all`
//!   picks the wgpu graphics API.
//!
//! The windowed [`run`] loop steps the simulation at a fixed rate and presents
//! once per redraw at the display rate, blending the last two ticks
//! ([`FramePacer`], [`FrameHistory`], [`interpolate_frame`]).
//!
//! The optional `dlss` feature (forwarding to `engine-dlss/ngx-vulkan`) lets a
//! 3D camera's `upscaler` request DLSS Super Resolution; see [`request_upscaler_gpu`].
//!
//! Games compile into the host executable and use this exact `wgpu` type universe.
//! Register render features ([`render_pipeline::PipelineFeature`]) in a
//! [`PipelineFeatures`] resource before launching the runner, or construct
//! [`GpuRenderer`] directly for another host. The runner adds the world and
//! physics render features by default ([`install_default_render_features`]);
//! they stay inert without matching components and can be disabled per camera
//! with `Camera3D.render_features`.

#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod accessibility;
mod backend;
mod camera;
mod defaults;
mod dlss;
mod error;
pub mod hdr;
mod input;
mod interpolation;
mod outputs;
mod pacing;
mod present_timing;
mod renderer;
mod runner;
mod shader;
pub mod skin_compute;
mod window;

pub use backend::*;
pub use camera::*;
pub use defaults::{
    DefaultRenderFeatures, install_default_render_features, register_default_render_features,
};
pub use dlss::{
    DEFAULT_NGX_PROJECT_ID, DlssConfig, DlssRequest, NGX_LOG_DIR_ENV_VAR, NGX_RUNTIME_DIR_ENV_VAR,
    UpscalerDevice, build_unavailable_reason, fg_build_unavailable_reason, request_upscaler_gpu,
};
pub use engine_audio::{AudioOutput, output_devices};
pub use engine_project::{HostService, HostServiceExit};
pub use engine_render;
pub use engine_render_pipeline as render_pipeline;
pub use engine_render_pipeline::PipelineFeatures;
pub use engine_render_rt as render_rt;
pub use engine_render_wgpu::{
    BACKEND_ENV_VAR, DXC_FILE, DeviceFeatureReport, DeviceFeatureRequest, GpuContext,
    GpuRequirements, OffscreenTarget, RenderTargetInfo, WgpuBackend, WgpuBackends, WgpuOptions,
};
pub use error::{BoxError, Error, ExternalError, Result};
pub use hdr::{
    HDR_ENV_VAR, HDR_PAPER_WHITE_ENV_VAR, HDR_PEAK_ENV_VAR, HdrChoice, HdrPreference, HdrRequest,
    HdrSelection, HdrStatus, select_hdr_surface,
};
#[cfg(feature = "system-clipboard")]
pub use input::clipboard;
pub use input::{
    Controllers, ImeCursorArea, KeyPress, TextInputState, TextModifiers, ime_cursor_area,
    key_token, translate_ime, translate_key, translate_window_event,
};
pub use interpolation::*;
pub use outputs::OutputSelection;
pub use pacing::*;
pub use renderer::*;
pub use runner::*;
pub use shader::validate_wgsl;
pub use wgpu;
pub use window::*;
pub use winit;

/// Register eligible UI rendering defaults before a GPU host extracts its
/// first frame. Explicit `engine_ui_render::install_with` options win.
///
/// # Errors
///
/// Returns an error if installing the UI rendering defaults fails.
pub fn install_default_ui_features(app: &mut engine_core::EngineApp) -> Result<()> {
    engine_ui_render::install_defaults(app).map_err(Error::external)
}
