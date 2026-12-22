//! Per-entity terrain state: the [`Terrains`] resource, asset loading and recorded failures.
use super::{MAX_TERRAINS, ResolvedLayer, install, invalid};
use crate::Result;
use crate::runtime::{AuthoredId, ProjectResource, RuntimeLog};
use crate::world::pcg::PcgSurfaceRegistry;
use crate::world::terrain::assets::load_terrain;
use crate::world::terrain::component::{TerrainCollision, TerrainComponent, TerrainMaterial};
use bevy_ecs::prelude::*;
use engine_terrain::{Heightfield, LodLayout, LodSettings, NodeKey, SampleRect};
use glam::Vec3;
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MorphClass {
    Unmorphed,
    Full,
    Partial,
}
pub(super) struct Chunk {
    pub(super) entity: Entity,
    pub(super) morph: MorphClass,
    pub(super) vertices: usize,
    pub(super) triangles: usize,
}
pub(super) struct Cpu {
    pub(super) lod: LodSettings,
    pub(super) layout: LodLayout,
    pub(super) viewer: Option<Vec3>,
    pub(super) revision: u64,
    pub(super) pending: Option<SampleRect>,
    pub(super) nodes: usize,
    pub(super) histogram: Vec<usize>,
    pub(super) budget_limited: bool,
}
/// Registered surface name, heightfield revision, world matrix and the `WorldOrigin.offset` the
/// surface was built for.
pub(super) type SurfaceBuilt = (String, u64, [[f32; 4]; 4], [f64; 3]);
pub(super) struct State {
    pub(super) asset: String,
    pub(super) field: Arc<Heightfield>,
    pub(super) materials: Vec<TerrainMaterial>,
    pub(super) layers: Vec<ResolvedLayer>,
    pub(super) images_loaded: bool,
    pub(super) cpu: Option<Cpu>,
    pub(super) chunks: BTreeMap<NodeKey, Chunk>,
    pub(super) colliders: BTreeMap<[u32; 2], (Entity, bool)>,
    pub(super) collision: Option<TerrainCollision>,
    pub(super) pending_collision: Option<SampleRect>,
    pub(super) surface: Option<SurfaceBuilt>,
    pub(super) surface_note: Option<String>,
    pub(super) render_path: &'static str,
    pub(super) render_note: Option<String>,
}

/// Runtime terrain state, one entry per `engine.Terrain` entity.
#[derive(Resource, Default)]
pub struct Terrains {
    pub(super) states: BTreeMap<Entity, State>,
    /// Entities the load and collision/surface sync could not serve, and why (capacity, bad
    /// asset, missing authored id). They are skipped; the rest of the world keeps ticking.
    pub(super) failures: BTreeMap<Entity, String>,
    /// Entities the render update could not serve, and why.
    pub(super) render_failures: BTreeMap<Entity, String>,
}

/// Records (and logs once per distinct reason) why `entity` could not be served; a success
/// clears the record.
pub(super) fn record_failure(world: &mut World, entity: Entity, render: bool, result: Result<()>) {
    let mut terrains = world.resource_mut::<Terrains>();
    let map = if render {
        &mut terrains.render_failures
    } else {
        &mut terrains.failures
    };
    let Err(error) = result else {
        map.remove(&entity);
        return;
    };
    let message = error.to_string();
    if map.get(&entity) == Some(&message) {
        return;
    }
    map.insert(entity, message.clone());
    if let Some(mut log) = world.get_resource_mut::<RuntimeLog>() {
        log.0
            .push(format!("terrain entity:{}: {message}", entity.to_bits()));
    }
}

/// Why `entity` has no terrain state or could not be updated (more than [`MAX_TERRAINS`]
/// terrain entities, an unreadable asset, no registered authored id, ...), if that is the
/// case. Such a terrain is skipped; the rest keep running.
pub fn failure(world: &World, entity: Entity) -> Option<String> {
    let terrains = world.get_resource::<Terrains>()?;
    terrains
        .failures
        .get(&entity)
        .or_else(|| terrains.render_failures.get(&entity))
        .cloned()
}

fn resolve_layers(field: &Heightfield, materials: &[TerrainMaterial]) -> Vec<ResolvedLayer> {
    field
        .layers()
        .iter()
        .enumerate()
        .map(|(i, layer)| {
            let m = materials.get(i).cloned().unwrap_or_default();
            ResolvedLayer {
                name: layer.name.clone(),
                tint: m.tint.unwrap_or(layer.tint),
                uv_tiling: m.uv_tiling.unwrap_or(layer.uv_tiling),
                texture: m.texture.or_else(|| layer.texture.clone()),
                image: None,
            }
        })
        .collect()
}

pub(super) fn despawn_generated(world: &mut World, state: &mut State) {
    for (_, chunk) in std::mem::take(&mut state.chunks) {
        world.despawn(chunk.entity);
    }
    for (_, (entity, _)) in std::mem::take(&mut state.colliders) {
        world.despawn(entity);
    }
    state.collision = None;
}

pub(super) fn component(world: &World, entity: Entity) -> Result<TerrainComponent> {
    world
        .get::<TerrainComponent>(entity)
        .cloned()
        .ok_or_else(|| invalid("terrain.component.missing", "Entity has no engine.Terrain"))
}

pub(super) fn ensure_loaded(world: &mut World, entity: Entity) -> Result<()> {
    let component = component(world, entity)?;
    component.validate()?;
    if !world.contains_resource::<Terrains>() {
        install(world);
    }
    if let Some(state) = world.resource_mut::<Terrains>().states.get_mut(&entity)
        && state.asset == component.asset
    {
        if state.materials != component.materials {
            state.layers = resolve_layers(&state.field, &component.materials);
            state.materials = component.materials.clone();
            state.images_loaded = false;
        }
        return Ok(());
    }
    {
        let terrains = world.resource::<Terrains>();
        if terrains.states.len() >= MAX_TERRAINS && !terrains.states.contains_key(&entity) {
            return Err(invalid(
                "terrain.capacity",
                format!("At most {MAX_TERRAINS} terrain entities"),
            ));
        }
    }
    let project = world
        .get_resource::<ProjectResource>()
        .ok_or_else(|| invalid("runtime.project.unavailable", "No project resource"))?
        .0
        .clone();
    let field = load_terrain(&project, &component.asset)?;
    let layers = resolve_layers(&field, &component.materials);
    let state = State {
        asset: component.asset.clone(),
        field: Arc::new(field),
        materials: component.materials.clone(),
        layers,
        images_loaded: false,
        cpu: None,
        chunks: BTreeMap::new(),
        colliders: BTreeMap::new(),
        collision: None,
        pending_collision: None,
        surface: None,
        surface_note: None,
        render_path: "hidden",
        render_note: None,
    };
    let previous = world
        .resource_mut::<Terrains>()
        .states
        .insert(entity, state);
    if let Some(mut previous) = previous {
        despawn_generated(world, &mut previous);
        if let Some((name, ..)) = previous.surface
            && let Some(mut registry) = world.get_resource_mut::<PcgSurfaceRegistry>()
        {
            registry.remove(&name);
        }
    }
    Ok(())
}

pub(super) fn owner_id(world: &World, entity: Entity) -> Result<String> {
    world
        .get::<AuthoredId>(entity)
        .map(|a| a.id.clone())
        .filter(|id| crate::services::find_entity(world, id) == Some(entity))
        .ok_or_else(|| {
            invalid(
                "terrain.owner",
                "engine.Terrain entities need an authored ID registered in the entity lookup",
            )
        })
}

#[allow(clippy::expect_used)] // Invariant: callers have just run `ensure_loaded` or read the key.
pub(super) fn take_state(world: &mut World, entity: Entity) -> State {
    world
        .resource_mut::<Terrains>()
        .states
        .remove(&entity)
        .expect("loaded")
}
pub(super) fn put_state(world: &mut World, entity: Entity, state: State) {
    world
        .resource_mut::<Terrains>()
        .states
        .insert(entity, state);
}
