//! Kernel: resources, components and the host trait that areas share with the runtime.
//! Imports only core-layer modules (`scripts/ci/check-project-layers.sh`).
use crate::{
    Error, Result,
    gameplay2d::TriggerEvent,
    input::BindingMap,
    persistence::PersistenceStore,
    schema::{Project, Scene},
};
use bevy_ecs::prelude::{Component, Entity, Resource, World};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// The authored identity of an entity.
#[derive(Component, Clone, Debug)]
pub struct AuthoredId {
    /// Authored entity ID.
    pub id: String,
    /// Entity name.
    pub name: String,
}
/// The loaded project.
#[derive(Resource, Clone)]
pub struct ProjectResource(pub Arc<Project>);
/// Messages logged by the runtime.
#[derive(Resource, Clone, Default)]
pub struct RuntimeLog(pub Vec<String>);
/// Entities by authored ID.
#[derive(Resource, Clone, Default)]
pub struct EntityLookup(pub BTreeMap<String, Entity>);
impl EntityLookup {
    /// The entity with authored ID `id`.
    pub fn get(&self, id: &str) -> Option<Entity> {
        self.0.get(id).copied()
    }
}
/// The input bindings in effect.
#[derive(Resource, Clone, Debug)]
pub struct InputSettings {
    /// Action bindings.
    pub bindings: BindingMap,
    /// Analog deadzone.
    pub deadzone: f32,
    /// Bumped on every rebind.
    pub revision: u64,
}
impl InputSettings {
    /// Replaces the bindings and deadzone.
    ///
    /// # Errors
    /// Returns an error when the bindings or the deadzone are invalid.
    pub fn rebind(&mut self, bindings: BindingMap, deadzone: f32) -> Result<()> {
        let check = crate::input::validate_bindings(&bindings, false);
        if !check.errors.is_empty() || !deadzone.is_finite() || !(0.0..1.0).contains(&deadzone) {
            return Err(Error::new(
                "input.bindings.invalid",
                check.errors.join("; "),
            ));
        }
        self.bindings = bindings;
        self.deadzone = deadzone;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }
}
/// Trigger events of the current tick.
#[derive(Resource, Clone, Default)]
pub struct TriggerEvents(pub Vec<TriggerEvent>);
/// Game state values kept across scenes.
#[derive(Resource, Clone, Default)]
pub struct GameState(pub serde_json::Map<String, serde_json::Value>);
/// The save store.
#[derive(Resource, Clone)]
pub struct Persistence(pub Arc<PersistenceStore>);
/// Names of the active control locks.
#[derive(Resource, Clone, Default)]
pub struct ControlLocks(pub BTreeSet<String>);
/// A requested scene change.
#[derive(Clone, Debug)]
pub struct SceneRequest {
    /// Scene asset to load.
    pub asset: String,
    /// Spawn point in that scene.
    pub spawn: String,
    /// Authored ID of the travelling entity.
    pub traveller: String,
}
/// The requested scene change, if any.
#[derive(Resource, Clone, Default)]
pub struct PendingScene(pub Option<SceneRequest>);
/// Current sprite frame of an entity.
#[derive(Component, Clone, Copy, Debug)]
pub struct SpriteFrame(pub usize);
/// The entity owning this one.
#[derive(Component, Clone, Copy, Debug)]
pub struct OwnedBy(pub Entity);
/// Extra condition on scene changes, run before a requested scene is prepared. The runtime
/// installs the check that refuses while a network session is attached; `services` sits below
/// `networking` and cannot name it.
#[derive(Resource, Clone, Copy)]
#[doc(hidden)]
pub struct SceneChangeGuard(pub fn(&World) -> Result<()>);
/// Absolute world-space position, in f64 metres, of the local simulation origin.
///
/// Local `Transform`/`WorldTransform` values are f32 and relative to this origin, so an
/// absolute position is `offset + local`. Installed into every runtime world. A value written
/// before the first tick is the initial origin; later changes should go through
/// `engine_project::world::coordinates::rebase_now` (a direct write is reconciled by the
/// next tick, see `engine_project::world::coordinates`).
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct WorldOrigin {
    /// Offset of the floating origin.
    pub offset: [f64; 3],
}
impl WorldOrigin {
    /// Absolute f64 position of a local f32 position.
    pub fn absolute(&self, local: [f32; 3]) -> [f64; 3] {
        std::array::from_fn(|i| self.offset[i] + f64::from(local[i]))
    }
    /// Local f32 position of an absolute f64 position (rounded once, after the subtraction).
    pub fn local(&self, absolute: [f64; 3]) -> [f32; 3] {
        std::array::from_fn(|i| (absolute[i] - self.offset[i]) as f32)
    }
}
/// The view of a live runtime that code below it may use. `engine_project::Runtime`
/// implements it, so every function that takes a host accepts a runtime.
pub trait RuntimeHost {
    /// The scene the runtime is playing.
    fn active_scene(&self) -> &Scene;
    /// Whether the runtime has started and not stopped.
    fn running(&self) -> bool;
    /// The ECS world.
    fn world(&self) -> &World;
    /// The ECS world, for changes.
    fn world_mut(&mut self) -> &mut World;
}
