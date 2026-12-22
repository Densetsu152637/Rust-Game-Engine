//! Per-entity foliage state: the [`Foliages`] resource, owner ids, logging and failures.
use super::invalid;
use crate::Result;
use crate::runtime::{AuthoredId, RuntimeLog};
use crate::world::foliage::assets::Loaded;
use crate::world::foliage::component::GenerationKey;
use crate::world::foliage::cpu::Cpu;
use crate::world::foliage::ground::GroundKey;
use bevy_ecs::prelude::*;
use engine_foliage::{FoliageField, FoliageType, TypeReport};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) struct State {
    pub(super) applied: Option<GenerationKey>,
    pub(super) ground_key: Option<std::result::Result<GroundKey, String>>,
    pub(super) ground_label: String,
    pub(super) types: Vec<FoliageType>,
    pub(super) field: Arc<FoliageField>,
    pub(super) loaded: Option<Loaded>,
    pub(super) cpu: Cpu,
    pub(super) render_path: &'static str,
    pub(super) notes: Vec<String>,
    pub(super) diagnostics: Vec<String>,
    pub(super) attempts: u64,
    pub(super) scatter: Vec<TypeReport>,
    pub(super) render_error: Option<String>,
    /// `WorldOrigin.offset` the field's positions are expressed in (assets are absolute: zero).
    pub(super) frame: [f64; 3],
}

impl State {
    #[allow(clippy::expect_used)] // Invariant: 32.0 is a valid cell size.
    pub(super) fn new() -> Self {
        Self {
            applied: None,
            ground_key: None,
            ground_label: String::new(),
            types: Vec::new(),
            field: Arc::new(FoliageField::new(32.0).expect("valid cell size")),
            loaded: None,
            cpu: Cpu::default(),
            render_path: "hidden",
            notes: Vec::new(),
            diagnostics: Vec::new(),
            attempts: 0,
            scatter: Vec::new(),
            render_error: None,
            frame: [0.0; 3],
        }
    }
}

/// Runtime foliage state, one entry per `engine.Foliage` entity.
#[derive(Resource, Default)]
pub struct Foliages {
    pub(super) states: BTreeMap<Entity, State>,
    /// Entities that could not be given a state (capacity, missing authored id) and why. The
    /// rest of the world keeps ticking; see [`failure`].
    pub(super) failures: BTreeMap<Entity, String>,
}

pub(super) fn owner_id(world: &World, entity: Entity) -> Result<String> {
    world
        .get::<AuthoredId>(entity)
        .map(|a| a.id.clone())
        .filter(|id| crate::services::find_entity(world, id) == Some(entity))
        .ok_or_else(|| {
            invalid(
                "foliage.owner",
                "engine.Foliage entities need an authored ID registered in the entity lookup",
            )
        })
}

pub(super) fn log(world: &mut World, id: &str, message: &str) {
    if let Some(mut log) = world.get_resource_mut::<RuntimeLog>() {
        log.0.push(format!("foliage {id}: {message}"));
    }
}

/// Why `entity` has no foliage state (more than [`MAX_FOLIAGES`](super::MAX_FOLIAGES) foliage entities, no
/// registered authored id), if that is the case. Such an entity is skipped; the rest keep running.
pub fn failure(world: &World, entity: Entity) -> Option<String> {
    world
        .get_resource::<Foliages>()?
        .failures
        .get(&entity)
        .cloned()
}
