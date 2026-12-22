//! Per-view lighting: CPU culling of the light list, the uploaded GPU light
//! list, shadow view allocation in the shadow atlas, the sky inputs an atmosphere
//! and the clouds fill, the fog inputs `engine.fog` publishes, the light cluster grid
//! (built on the GPU by `engine.lights.clusters`), the `engine::view` bind
//! groups and the per-view [`LightingReport`].

mod fog;
mod groups;
mod plan;
mod renderer;
mod resources;
mod sky;
mod view;

pub(crate) use groups::view_layout_entries;
pub(crate) use plan::plan_lights;
pub(crate) use renderer::LightingRenderer;
pub(crate) use sky::{CLOUD_SHADOW_EDGE, CloudShadowLookup, SKY_EDGE, SKY_MAP_SLICES, SkyInputs};
#[cfg(test)]
pub(crate) use sky::{SKY_AERIAL_SLICES, SKY_ROUGHNESS_SLICES, SKY_VOLUME_SIZE};
pub(crate) use view::ViewLighting;

use crate::lights::{GpuLight, GpuShadow, LightList};
use crate::shadows::{ShadowAtlasConfig, ShadowRenderView};
use crate::view::ViewData;
use glam::{Mat4, Vec3, Vec4};

/// Froxel grid: clusters across, down and in (logarithmic) depth.
pub const CLUSTER_DIMS: [u32; 3] = [16, 9, 24];
/// Longest light list of one cluster; longer lists are truncated (counted
/// in [`ClusterStats::overflowed_clusters`]).
pub const MAX_LIGHTS_PER_CLUSTER: u32 = 256;
/// Most overflow reasons one report keeps.
pub const MAX_LIGHTING_REASONS: usize = 4;

const CLUSTER_COUNT: u32 = CLUSTER_DIMS[0] * CLUSTER_DIMS[1] * CLUSTER_DIMS[2];
const CLUSTER_HEADER_BYTES: u64 = 64;
const READBACK_BYTES: u64 = 32;

/// How local lights reach the lighting shader in a view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClusterMode {
    /// Per-fragment lists from the cluster grid.
    #[default]
    Clustered,
    /// Every uploaded local light per fragment (`engine.lights.clusters`
    /// disabled in the view).
    AllLights,
}

impl ClusterMode {
    /// Stable lowercase name used in status reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Clustered => "clustered",
            Self::AllLights => "all_lights",
        }
    }
}

/// GPU-side cluster statistics of a completed cluster pass (read back
/// without stalling, so they describe an earlier frame of the view).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClusterStats {
    /// Clusters whose light list exceeded [`MAX_LIGHTS_PER_CLUSTER`].
    pub overflowed_clusters: u32,
    /// Longest list before truncation.
    pub longest_list: u32,
    /// Light references stored in all lists.
    pub stored_entries: u32,
    /// Clusters with at least one light.
    pub nonempty_clusters: u32,
    /// GPU time of the cluster pass, when the device has timestamp queries.
    pub gpu_nanoseconds: Option<u64>,
}

/// What lighting did in one view's frame.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LightingReport {
    /// Lights in the frame's [`LightList`].
    pub submitted: usize,
    /// Local lights outside the view frustum or with zero intensity.
    pub culled: usize,
    /// Visible lights dropped by the [`MAX_LIGHTS`](crate::lights::MAX_LIGHTS)
    /// budget (farthest first).
    pub over_budget: usize,
    /// Uploaded directional lights.
    pub directional: usize,
    /// Uploaded local lights (point, spot, area).
    pub local: usize,
    /// How local lights reached the shader.
    pub cluster_mode: ClusterMode,
    /// Local lights the cluster pass assigned to clusters (0 without it).
    pub clustered: usize,
    /// The cluster grid, [`CLUSTER_DIMS`].
    pub cluster_dims: [u32; 3],
    /// Latest completed GPU readback of the cluster pass.
    pub cluster_stats: Option<ClusterStats>,
    /// Whether `engine.shadows` runs in this view.
    pub shadows_enabled: bool,
    /// Lights with shadow views this frame.
    pub shadowed_lights: usize,
    /// Shadow views rendered this frame.
    pub shadow_views: usize,
    /// Lights that requested a shadow but did not get one (atlas or view
    /// budget; see `overflow`).
    pub shadow_dropped: usize,
    /// Edge of an atlas page in texels.
    pub atlas_page_size: u32,
    /// Atlas pages holding this frame's shadow views.
    pub atlas_pages: u32,
    /// Texels allocated to shadow views.
    pub atlas_texels_used: u64,
    /// Texels of all pages.
    pub atlas_texels_capacity: u64,
    /// Why lights or shadows were dropped (at most [`MAX_LIGHTING_REASONS`]).
    pub overflow: Vec<String>,
}

impl LightingReport {
    fn reason(&mut self, reason: String) {
        if self.overflow.len() < MAX_LIGHTING_REASONS {
            self.overflow.push(reason);
        }
    }
}

/// The CPU result of planning a view's lights.
#[derive(Clone, Debug)]
pub(crate) struct LightPlan {
    pub lights: Vec<GpuLight>,
    pub directional: u32,
    pub shadows: Vec<GpuShadow>,
    pub draws: Vec<ShadowRenderView>,
    pub pages: u32,
    pub header: [u8; CLUSTER_HEADER_BYTES as usize],
    pub report: LightingReport,
}

/// Inputs of [`plan_lights`].
pub(crate) struct LightingFrame<'a> {
    pub view: &'a ViewData,
    pub lights: &'a LightList,
    pub shadows: bool,
    pub clusters: bool,
    pub atlas: ShadowAtlasConfig,
}

/// Normalised frustum planes (`xyz . p + w >= 0` inside) of a WebGPU
/// clip-from-world matrix.
pub fn frustum_planes(clip_from_world: Mat4) -> [Vec4; 6] {
    let (r0, r1, r2, r3) = (
        clip_from_world.row(0),
        clip_from_world.row(1),
        clip_from_world.row(2),
        clip_from_world.row(3),
    );
    [r3 + r0, r3 - r0, r3 + r1, r3 - r1, r2, r3 - r2]
        .map(|plane| plane / plane.truncate().length().max(1e-20))
}

/// Whether a sphere intersects the frustum (conservative).
pub fn sphere_in_frustum(planes: &[Vec4; 6], center: Vec3, radius: f32) -> bool {
    planes
        .iter()
        .all(|plane| plane.truncate().dot(center) + plane.w >= -radius)
}

#[cfg(test)]
mod tests;
