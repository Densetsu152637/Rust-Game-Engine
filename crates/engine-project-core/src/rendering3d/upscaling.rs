//! Upscaler and frame generation requests, reported status and runtime control.
use crate::{Error, Result};
use serde::{Deserialize, Serialize};

/// Which temporal upscaler renders the 3D scene before 2D sprites/UI.
///
/// Exactly one owner supplies the view's jitter and one Upscale winner runs
/// per view. The modes are mutually exclusive by construction: the request
/// names its owner, and a runtime override (`UpscalerControl`) replaces the
/// authored request as a whole. DLSS never silently becomes the native
/// resolve: only [`Self::AutoTemporal`] asks for that substitution.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum UpscalerMode {
    /// Render the 3D scene at output resolution (the default).
    #[default]
    None,
    /// NVIDIA DLSS Super Resolution through NGX on Vulkan. Requires an engine
    /// build with the desktop `dlss` feature, the official SDK and runtime, and
    /// a supported NVIDIA GPU; otherwise the scene renders natively and the
    /// status reports why.
    DlssSr,
    /// The engine's own vendor-neutral temporal resolve (WGSL): jittered
    /// colour, depth and motion vectors, history reprojection, neighbourhood
    /// clipping and disocclusion rejection. `quality` picks the render scale
    /// (`dlaa` renders at output size: temporal anti-aliasing). It is not
    /// FSR, XeSS or DLSS and makes no claim of equivalent quality.
    NativeTemporal,
    /// DLSS Super Resolution when it can run on this device, otherwise the
    /// native temporal resolve; the status reports which one ran and why.
    AutoTemporal,
}

impl UpscalerMode {
    /// Whether the request may use DLSS Super Resolution.
    pub fn requests_dlss(self) -> bool {
        matches!(self, Self::DlssSr | Self::AutoTemporal)
    }

    /// Whether the request may use the native temporal resolve.
    pub fn allows_native_temporal(self) -> bool {
        matches!(self, Self::NativeTemporal | Self::AutoTemporal)
    }
}

/// Which implementation resolved the last frame, when one did.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpscalerBackend {
    /// NVIDIA DLSS Super Resolution.
    DlssSr,
    /// NVIDIA DLSS Ray Reconstruction combined denoising and upscaling.
    DlssRr,
    /// The engine's native temporal resolve.
    NativeTemporal,
}

/// DLSS quality preset. `dlaa` keeps the render size equal to the output size
/// (anti-aliasing only); the others let NGX choose a smaller render size. The
/// native temporal resolve uses the same names with
/// [`UpscalerQuality::native_render_scale`].
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum UpscalerQuality {
    /// Smallest render size (one third per axis natively).
    UltraPerformance,
    /// Half resolution per axis natively.
    Performance,
    /// 0.58 per axis natively.
    Balanced,
    /// Two thirds per axis natively (the default).
    #[default]
    Quality,
    /// Render at output size: anti-aliasing only.
    Dlaa,
}

impl UpscalerQuality {
    /// Per-axis render scale of the native temporal resolve. These are the
    /// conventional preset ratios; they are not a quality claim.
    pub fn native_render_scale(self) -> f32 {
        match self {
            Self::UltraPerformance => 1.0 / 3.0,
            Self::Performance => 0.5,
            Self::Balanced => 0.58,
            Self::Quality => 2.0 / 3.0,
            Self::Dlaa => 1.0,
        }
    }

    /// Render size for `output` (each axis at least one pixel, at most `output`).
    pub fn native_render_size(self, output: [u32; 2]) -> [u32; 2] {
        let scale = self.native_render_scale();
        output.map(|n| ((n as f32 * scale).round() as u32).clamp(1, n.max(1)))
    }
}

/// An upscaler request.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct UpscalerSettings {
    /// Which upscaler to use.
    pub mode: UpscalerMode,
    /// Quality preset.
    pub quality: UpscalerQuality,
}

/// What the renderer did with the upscaler request of the last presented 3D frame.
#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpscalerState {
    /// No renderer has presented a 3D frame (for example a headless run).
    #[default]
    NotRendered,
    /// No upscaler was requested; the scene rendered at output resolution.
    Native,
    /// The requested upscaler (see `UpscalerStatus::backend`) resolved this
    /// frame's scene; `render_size` is its input size.
    Active,
    /// An upscaler was requested but the scene rendered natively; see `fallback_reason`.
    Fallback,
}

/// Longest fallback reason kept in [`UpscalerStatus`], in bytes.
pub const MAX_UPSCALER_REASON_BYTES: usize = 512;

/// Renderer-reported upscaler state. `Active` is reported only for a frame whose
/// DLSS evaluation or native temporal resolve succeeded; `evaluated_frames`
/// counts successful evaluations. With `auto_temporal`, `Active` plus a
/// `fallback_reason` means the native resolve ran because DLSS could not.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct UpscalerStatus {
    /// The request in effect.
    pub requested: UpscalerSettings,
    /// What the renderer did with it.
    pub state: UpscalerState,
    /// Why the request fell back, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Size the scene rendered at.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub render_size: Option<[u32; 2]>,
    /// Output size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_size: Option<[u32; 2]>,
    /// Successful upscaler evaluations.
    pub evaluated_frames: u64,
    /// Temporal history discards (first frame, cuts, resizes, quality changes).
    pub history_resets: u64,
    /// Graphics adapter name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub adapter: Option<String>,
    /// Which implementation resolved the frame (`Active` only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<UpscalerBackend>,
    /// Spatial AA was requested but yielded to the temporal resolve this frame.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub spatial_aa_skipped: bool,
}

/// `reason` truncated to [`MAX_UPSCALER_REASON_BYTES`] on a character boundary.
pub fn bounded_upscaler_reason(reason: &str) -> String {
    let mut end = reason.len().min(MAX_UPSCALER_REASON_BYTES);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    reason[..end].to_owned()
}

/// Whether presentation inserts generated frames between real frames.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum FrameGenerationMode {
    /// No generated frames (the default).
    #[default]
    Off,
    /// NVIDIA DLSS Frame Generation through NGX on Vulkan (desktop `dlss`
    /// feature, official SR and FG runtimes, supported NVIDIA GPU).
    DlssFg,
}

/// Inclusive multiplier range: presented frames per real frame.
pub const FRAME_GENERATION_MULTIPLIERS: std::ops::RangeInclusive<u32> = 2..=4;

/// A frame generation request.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(default, deny_unknown_fields)]
pub struct FrameGenerationSettings {
    /// Whether frames are generated.
    pub mode: FrameGenerationMode,
    /// Presented frames per rendered frame: 2 inserts one generated frame,
    /// 4 inserts three. The renderer also checks NGX's reported maximum.
    pub multiplier: u32,
}
impl Default for FrameGenerationSettings {
    fn default() -> Self {
        Self {
            mode: FrameGenerationMode::Off,
            multiplier: 2,
        }
    }
}
impl FrameGenerationSettings {
    /// Checks that every value is in range.
    ///
    /// # Errors
    /// Returns `camera3d.frame_generation.invalid` when the multiplier is outside
    /// [`FRAME_GENERATION_MULTIPLIERS`].
    pub fn validate(&self) -> Result<()> {
        if !FRAME_GENERATION_MULTIPLIERS.contains(&self.multiplier) {
            return Err(Error::new(
                "camera3d.frame_generation.invalid",
                "Frame generation multiplier must be 2, 3 or 4",
            ));
        }
        Ok(())
    }
}

/// What the renderer did with the frame generation request of the last frame.
#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FrameGenerationState {
    /// No renderer has produced a 3D frame (for example a headless run).
    #[default]
    NotRendered,
    /// Not requested; only real frames are produced.
    Off,
    /// The last real frame went through NGX frame generation.
    Active,
    /// Requested but not running; only real frames are produced.
    Fallback,
}

/// Renderer-reported frame generation state. Counters only include frames
/// that an actual NGX evaluation produced.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct FrameGenerationStatus {
    /// The request in effect.
    pub requested: FrameGenerationSettings,
    /// What the renderer did with it.
    pub state: FrameGenerationState,
    /// Why the request fell back, when it did.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fallback_reason: Option<String>,
    /// Effective multiplier of an active frame.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multiplier: Option<u32>,
    /// NGX's maximum generated frames per real frame, once known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multi_frame_max: Option<u32>,
    /// Presentable generated frames produced by NGX.
    pub generated_frames: u64,
    /// Generated frames a host presented to a window surface.
    pub presented_frames: u64,
    /// Real frames evaluated with reset (no interpolation from history).
    pub history_resets: u64,
}

/// Runtime frame generation control, the sibling of [`UpscalerControl`].
/// Callbacks may set `override_settings` and `reset_history` (both upscaler
/// and frame generation history are reset by either flag); the host writes
/// `status` after each frame.
#[derive(bevy_ecs::prelude::Resource, Clone, Debug, Default)]
pub struct FrameGenerationControl {
    /// Request that replaces the authored one while set.
    pub override_settings: Option<FrameGenerationSettings>,
    /// Set to discard frame generation and upscaler history.
    pub reset_history: bool,
    /// Status of the last frame, written by the host.
    pub status: FrameGenerationStatus,
}

/// Runtime upscaler control shared by native callbacks and the host renderer.
/// Callbacks may set `override_settings` (replacing the active camera's authored
/// `upscaler` while set) and `reset_history` (discard temporal history on the
/// next presented frame, for example after a camera cut). The host writes
/// `status` after each presented frame; callbacks should treat it as read-only.
#[derive(bevy_ecs::prelude::Resource, Clone, Debug, Default)]
pub struct UpscalerControl {
    /// Request that replaces the active camera's authored `upscaler` while set.
    pub override_settings: Option<UpscalerSettings>,
    /// Set to discard temporal history on the next presented frame.
    pub reset_history: bool,
    /// Status of the last presented frame, written by the host.
    pub status: UpscalerStatus,
}
