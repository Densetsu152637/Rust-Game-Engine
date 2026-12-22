//! Authored destruction (`engine.Destructible3D`): Voronoi pre-fracture of a rigid body when
//! contact load crosses a threshold, with debris spawning, pooling, sleeping and expiry.
//!
//! The body (a box, a convex hull, or any body with an authored closed `mesh`) is fractured
//! with `engine-destruction`. On fracture the intact body is removed from the simulation and
//! one dynamic convex-hull body per fragment is spawned as an owned entity; see
//! `docs/physics-destruction.md`. Runtime state lives in the [`DestructionState`] resource so
//! the native API and the feature hooks share it.
mod api;
mod feature;
mod geometry;
mod spawn;
mod state;

use super::{Bodies, PhysicsBody3D, Resolved, Worlds};
use bevy_ecs::prelude::*;
use engine_destruction::Fracture;
use glam::Vec3;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

pub use api::{
    debris_count, destructible_status, fracture_now, fragment_mesh, fragments, preview_fracture,
    set_fracture_threshold,
};
pub use engine_project_core::simulation::physics::destruction::{
    DebrisSettings, Destructible3D, DestructibleMesh, FracturePattern, RecyclePolicy, ThresholdMode,
};
pub(super) use feature::Destruction;

/// Seconds a fragment must stay below the sleep velocity before it is put to sleep.
pub const SLEEP_GRACE: f32 = 0.25;
/// Smallest fragment volume (m^3) engine-physics accepts as a dynamic convex hull.
const MIN_FRAGMENT_VOLUME: f32 = 1e-9;

/// Marker resource: a renderer that draws destruction fragments is installed (inserted by
/// `engine_physics_render::install_physics_extraction` while fragment drawing is enabled).
/// Scene extraction hides the intact mesh of a [`Fractured`] entity only while this resource
/// exists; without it nothing draws the fragments and hiding the mesh would make the object
/// vanish.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FragmentRenderer;
/// Runtime marker on a destructible entity that has fractured. Its `PhysicsBody3D` was
/// removed; scene extraction skips the intact mesh of a fractured entity while a
/// [`FragmentRenderer`] is installed.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct Fractured {
    /// Fragments spawned by the fracture.
    pub fragments: u32,
    /// Impulse of the fracturing hit in N*s.
    pub impulse: f32,
    /// World impact point.
    pub point: Vec3,
}
/// Runtime marker on a spawned fragment entity.
#[derive(Component, Clone, Copy, Debug, PartialEq, Eq)]
pub struct DebrisFragment {
    /// The fractured entity.
    pub owner: Entity,
    /// Index within the fracture.
    pub index: u32,
}
/// Render mesh of a fragment, relative to the fragment entity's origin (its centroid).
/// Triangles flagged in `interior` are fracture surface.
#[derive(Clone, Debug, PartialEq)]
pub struct FragmentRender {
    /// Vertex positions.
    pub positions: Vec<Vec3>,
    /// Triangles indexing `positions`.
    pub triangles: Vec<[u32; 3]>,
    /// Per triangle: a fracture surface.
    pub interior: Vec<bool>,
}
/// One live fragment of a fractured entity.
#[derive(Clone, Debug, PartialEq)]
pub struct FragmentInfo {
    /// The fragment entity.
    pub entity: Entity,
    /// Index within the fracture.
    pub index: u32,
    /// Volume in m^3.
    pub volume: f32,
    /// Seconds since it spawned.
    pub age: f32,
}
/// What a fracture did.
#[derive(Clone, Debug, PartialEq)]
pub struct FractureReport {
    /// The spawned fragment entities still alive after pool recycling.
    pub fragments: Vec<Entity>,
    /// Impulse applied in N*s.
    pub impulse: f32,
    /// World impact point.
    pub point: Vec3,
}
/// Damage and fracture state of one destructible.
#[derive(Clone, Debug, PartialEq)]
pub struct DestructibleStatus {
    /// The entity has fractured.
    pub fractured: bool,
    /// Accumulated damage.
    pub damage: f32,
    /// The authored `health`, if any.
    pub health: Option<f32>,
    /// The authored `threshold`.
    pub threshold: f32,
    /// Fragments are cached from a pre-fracture.
    pub prefractured: bool,
    /// Fragments of this entity still alive.
    pub live_fragments: usize,
    /// Why the last attempt to fracture was refused (for example a fragment density outside
    /// the accepted range). Impact triggers stay off until the component or body changes.
    pub refused: Option<String>,
}

/// A refused fracture attempt: the reason, and the authored state it applies to.
struct Refusal {
    reason: String,
    config: Destructible3D,
    body: PhysicsBody3D,
}
struct Cached {
    config: Destructible3D,
    body: PhysicsBody3D,
    scale: Vec3,
    fracture: Arc<Fracture>,
}
#[derive(Default)]
struct Pending {
    peak_impulse: f32,
    peak_force: f32,
    point: Option<Vec3>,
    damage: f32,
}
struct Debris {
    owner: Entity,
    index: u32,
    id: String,
    pool: String,
    max_active: u32,
    recycle: RecyclePolicy,
    sequence: u64,
    volume: f32,
    age: f32,
    lifetime: f32,
    sleep_velocity: f32,
    slow_for: f32,
}
/// Shared runtime state of the destruction feature and its native API.
#[derive(Resource, Default)]
pub(crate) struct DestructionState {
    pending: BTreeMap<Entity, Pending>,
    damage: BTreeMap<Entity, f32>,
    debris: BTreeMap<Entity, Debris>,
    meshes: BTreeMap<Entity, Arc<FragmentRender>>,
    cache: Mutex<BTreeMap<Entity, Cached>>,
    refused: BTreeMap<Entity, Refusal>,
    sequence: u64,
    tick_time: f32,
}
struct Trigger {
    point: Option<Vec3>,
    impulse: f32,
    force: f32,
    cause: &'static str,
}
struct Event {
    name: &'static str,
    target: Entity,
    payload: Value,
}
struct Parts<'a> {
    worlds: &'a mut Worlds,
    bodies: &'a Bodies,
    settings: &'a Resolved,
}
