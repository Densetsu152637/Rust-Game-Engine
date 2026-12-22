//! Runtime foliage service: generates or loads instances, keeps them on the ground, draws
//! them through the CPU cluster fallback or publishes them for the GPU feature, and exposes
//! the native painting and query API.
mod api;
mod generation;
mod render;
mod state;
mod sync;

pub use api::{export_asset, field, paint, status, types};
pub use render::update_foliage_render;
pub use state::{Foliages, failure};
pub use sync::sync_foliage;

use crate::Error;
use crate::content::{Mesh, Texture};
use bevy_ecs::prelude::*;
use engine_foliage::{FoliageField, LodBands, TypeReport, WindParams};
use std::sync::Arc;

/// Most `engine.Foliage` entities in one world.
pub const MAX_FOLIAGES: usize = 16;

fn invalid(code: &str, message: impl Into<String>) -> Error {
    Error::new(code, message)
}

/// Marker resource: a GPU foliage renderer (the `world.foliage` render feature of
/// `engine-world-render`) is installed. `render_mode: auto` foliage then builds no CPU
/// cluster entities and publishes itself in [`FoliageRenderSet`] instead.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FoliageGpuRenderer;

/// The billboard of a type as drawn.
#[derive(Clone, Debug)]
pub struct RenderImpostor {
    pub texture: Arc<Texture>,
    /// Width and height in metres at scale 1.
    pub size: [f32; 2],
}

/// One foliage type as the GPU feature draws it.
#[derive(Clone, Debug)]
pub struct FoliageRenderType {
    pub name: String,
    /// LOD 0 first.
    pub meshes: Vec<Arc<Mesh>>,
    pub texture: Option<Arc<Texture>>,
    pub tint: [f32; 4],
    pub impostor: Option<RenderImpostor>,
    pub bands: LodBands,
    /// How strongly the wind bends the type (0..=1).
    pub wind_weight: f32,
}

/// A foliage set the GPU feature draws this frame.
#[derive(Clone, Debug)]
pub struct FoliageRenderItem {
    pub owner: Entity,
    /// Authored id of the foliage entity.
    pub id: String,
    pub types: Vec<FoliageRenderType>,
    /// The instances (shared, not copied).
    pub field: Arc<FoliageField>,
    pub wind: WindParams,
}

/// Foliage on the GPU path, rebuilt after transforms each tick. The render extraction copies
/// it into the render world.
#[derive(Resource, Clone, Debug, Default)]
pub struct FoliageRenderSet {
    pub items: Vec<FoliageRenderItem>,
}

/// Snapshot of one foliage entity's runtime state.
#[derive(Clone, Debug, PartialEq)]
pub struct FoliageStatus {
    pub instances: usize,
    pub cells: usize,
    /// Field revision (changes with every edit, regeneration and re-projection).
    pub revision: u64,
    /// Instances per type, in type order.
    pub per_type: Vec<(String, usize)>,
    /// `cpu-clusters`, `gpu-feature` or `hidden`.
    pub render_path: &'static str,
    /// CPU path: cluster entities, their vertices and clusters per level (mesh LOD 0..=3,
    /// impostor).
    pub cluster_entities: usize,
    pub cpu_vertices: usize,
    pub cluster_levels: [usize; 5],
    /// CPU path: some clusters were dropped or trimmed by `cpu_vertex_budget`.
    pub budget_limited: bool,
    /// Generation and loading attempts so far.
    pub attempts: u64,
    /// Rejection counts of the last scatter (generated mode).
    pub scatter: Vec<TypeReport>,
    /// What the ground is (`terrain:<id>`, `surface:<name>`) or why there is none.
    pub ground: String,
    /// Empty on success; otherwise why the last attempt failed (the previous output stays).
    pub diagnostics: Vec<String>,
    pub notes: Vec<String>,
}

pub(super) fn install(world: &mut World) {
    world.insert_resource(Foliages::default());
    world.insert_resource(FoliageRenderSet::default());
}
