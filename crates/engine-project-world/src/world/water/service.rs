//! Runtime water service: the simulation clock, compiled surfaces (Gerstner sets, FFT ocean
//! frames, river splines), shoreline ground from terrains, buoyancy impulses, the CPU fallback
//! surface meshes, the GPU render set and the native query API.
use super::component::{WaterBodyComponent, WaterKind, WaveModel};
use crate::runtime::AuthoredId;
use bevy_ecs::prelude::*;
use engine_terrain::Heightfield;
use engine_water::{GerstnerSet, OceanSpectrum, RiverSpline, Underwater, WaterSurface};
use glam::{Mat4, Vec3};
use std::collections::BTreeMap;
use std::sync::Arc;

mod buoyancy;
mod mesh;
mod query;
mod render;
mod step;

pub use mesh::grid_point;
pub use query::{
    buoyancy_status, failure, status, surface, underwater_at, water_at, water_at_filtered,
};
pub use render::update_water_render;
pub use step::step_water;

/// Most `engine.WaterBody` entities in one world.
pub const MAX_WATER_BODIES: usize = 64;
/// Most `engine.Buoyancy` bodies simulated per tick.
pub const MAX_BUOYANT_BODIES: usize = 1024;

/// Marker resource: the `world.water` GPU feature (`engine-world-render`) is installed, so
/// `render_mode: auto` water bodies publish themselves in [`WaterRenderSet`] instead of
/// spawning CPU surface meshes.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WaterGpuRenderer;

/// The water simulation clock: advanced by every tick's `dt` in `pre_simulation`, so wave
/// phases, buoyancy, CPU meshes and the GPU feature all see the same time.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct WaterClock {
    /// Simulated seconds since the runtime started.
    pub time: f64,
    /// Ticks since the runtime started.
    pub ticks: u64,
}

/// One GPU-path water body, as the `world.water` feature draws it.
#[derive(Clone, Debug)]
pub struct WaterRenderItem {
    /// The entity with the `engine.WaterBody`.
    pub owner: Entity,
    /// Authored id of the water entity.
    pub id: String,
    /// Ocean, lake or river.
    pub kind: WaterKind,
    /// The surface at the current clock (waves, ocean frame, river, optics, shoreline).
    pub surface: Arc<WaterSurface>,
    /// World transform of the body.
    pub world_from_local: [[f32; 4]; 4],
    /// Half size of the surface in local X and Z.
    pub half_extent: [f32; 2],
    /// Grid cells per side.
    pub grid_resolution: u32,
    /// Authored opaque depth-only shadow policy.
    pub cast_shadows: bool,
    /// Per grid vertex `(amplitude factor, shoreline foam)`, row-major over
    /// `(grid_resolution + 1)^2` vertices; `None` without ground (open water).
    pub shore: Option<Arc<Vec<[f32; 2]>>>,
    /// Bumped whenever the surface definition (not only time) changed.
    pub revision: u64,
}

/// The GPU-path water bodies of this tick.
#[derive(Resource, Clone, Debug, Default)]
pub struct WaterRenderSet {
    /// One item per visible body on the GPU path.
    pub items: Vec<WaterRenderItem>,
    /// The water clock (seconds, wave time is `time * time_scale` per body).
    pub time: f32,
}

/// Underwater state of the active `Camera3D` after the last tick.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct UnderwaterView {
    /// The water body the camera is in and its fog.
    pub water: Option<String>,
    /// Depth and fog at the camera, when below a surface.
    pub underwater: Option<Underwater>,
}

/// Counts and notes for telemetry and tests.
#[derive(Clone, Debug, PartialEq)]
pub struct WaterStatus {
    /// Ocean, lake or river.
    pub kind: WaterKind,
    /// Wave model.
    pub model: WaveModel,
    /// `cpu-mesh`, `gpu-feature` or `hidden`.
    pub render_path: &'static str,
    /// CPU path: vertices of the surface mesh.
    pub mesh_vertices: usize,
    /// CPU path: triangles of the surface mesh.
    pub mesh_triangles: usize,
    /// Wave time of the current surface (s).
    pub wave_time: f32,
    /// Gerstner: Lipschitz constant of the horizontal displacement and the steepness scale.
    pub lipschitz: Option<f32>,
    /// Gerstner: factor applied to the wave steepness.
    pub steepness_scale: Option<f32>,
    /// FFT: significant wave height of the spectrum (m).
    pub significant_height: Option<f32>,
    /// River: discharge (m^3/s) and length (m).
    pub discharge: Option<f32>,
    /// River: length in metres.
    pub river_length: Option<f32>,
    /// Whether terrain shapes the shoreline.
    pub shoreline_ground: bool,
    /// Bumped whenever the surface definition changed.
    pub revision: u64,
    /// Remarks on the body's settings and drawing.
    pub notes: Vec<String>,
}

/// What buoyancy did to one body in the last tick.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BuoyancyStatus {
    /// Sample points of the body.
    pub points: usize,
    /// Share of the volume below water.
    pub submerged_fraction: f32,
    /// Volume below water.
    pub submerged_volume: f32,
    /// Upward force applied.
    pub buoyant_force: f32,
    /// Why the body did not float or the impulse failed.
    pub notes: Vec<String>,
}

/// World-space answer of a water query.
#[derive(Clone, Debug, PartialEq)]
pub struct WaterQuery {
    /// The water body entity.
    pub entity: Entity,
    /// Authored id of the body.
    pub id: String,
    /// World height of the surface above the point.
    pub surface_height: f32,
    /// Surface normal, world space.
    pub normal: Vec3,
    /// Water velocity (flow plus orbital motion), world space.
    pub velocity: Vec3,
    /// `surface_height - point.y` (positive below the surface).
    pub depth: f32,
    /// Depth and fog, when the point is below the surface.
    pub underwater: Option<Underwater>,
    /// Foam on wave crests.
    pub crest_foam: f32,
    /// Foam from the shoreline.
    pub shore_foam: f32,
    /// Shoreline wave amplitude factor.
    pub amplitude: f32,
    /// Error left by the wave surface inversion.
    pub residual: f32,
}

struct Body {
    component: WaterBodyComponent,
    id: String,
    spectrum: Option<Arc<OceanSpectrum>>,
    gerstner: Option<Arc<GerstnerSet>>,
    river: Option<Arc<RiverSpline>>,
    surface: Arc<WaterSurface>,
    world_from_local: Mat4,
    local_from_world: Mat4,
    revision: u64,
    mesh: Option<Entity>,
    mesh_counts: (usize, usize),
    render_path: &'static str,
    notes: Vec<String>,
    /// Wave time of the current surface in seconds (`clock * time_scale`), for telemetry; the
    /// waves themselves are evaluated from the f64 clock (see `step::advance`).
    wave_time: f32,
}

/// Runtime water state, one entry per `engine.WaterBody` entity.
#[derive(Resource, Default)]
pub struct Waters {
    bodies: BTreeMap<Entity, Body>,
    buoyancy: BTreeMap<Entity, BuoyancyStatus>,
    /// Centre of mass of every buoyant body after the previous tick, for its mean velocity.
    previous: BTreeMap<Entity, Vec3>,
    ground: Arc<Ground>,
    revisions: u64,
    /// Water bodies skipped by the last tick and why (more than [`MAX_WATER_BODIES`] bodies, a
    /// singular transform, an invalid wave setup). The rest of the world keeps ticking.
    failures: BTreeMap<Entity, String>,
}

/// Terrain heights snapshot for shoreline attenuation (world space).
#[derive(Default)]
struct Ground {
    terrains: Vec<(Arc<Heightfield>, Mat4, Mat4)>,
}
impl Ground {
    fn world_height(&self, x: f32, z: f32) -> Option<f32> {
        let mut best: Option<f32> = None;
        for (field, world_from_local, local_from_world) in &self.terrains {
            let local = local_from_world.transform_point3(Vec3::new(x, 0.0, z));
            if !field.contains(local.x, local.z) || field.is_hole_at(local.x, local.z) {
                continue;
            }
            let h = field.height_at(local.x, local.z);
            let y = world_from_local
                .transform_point3(Vec3::new(local.x, h, local.z))
                .y;
            best = Some(best.map_or(y, |b| b.max(y)));
        }
        best
    }
}

/// Marks the generated CPU surface mesh entity of a water body.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct WaterMesh {
    /// The water body entity.
    pub owner: Entity,
}

pub(super) fn install(world: &mut World) {
    world.insert_resource(Waters::default());
    world.insert_resource(WaterClock::default());
    world.insert_resource(WaterRenderSet::default());
    world.insert_resource(UnderwaterView::default());
}

fn authored_id(world: &World, entity: Entity) -> String {
    world
        .get::<AuthoredId>(entity)
        .map(|a| a.id.clone())
        .unwrap_or_else(|| format!("entity:{}", entity.to_bits()))
}

/// Ground under water-local `(x, z)` in water-local height, from the world snapshot.
fn local_ground<'a>(ground: &'a Ground, body: &'a Body) -> impl Fn(f32, f32) -> Option<f32> + 'a {
    move |x, z| {
        let w = body.world_from_local.transform_point3(Vec3::new(x, 0.0, z));
        let g = ground.world_height(w.x, w.z)?;
        Some(
            body.local_from_world
                .transform_point3(Vec3::new(w.x, g, w.z))
                .y,
        )
    }
}
