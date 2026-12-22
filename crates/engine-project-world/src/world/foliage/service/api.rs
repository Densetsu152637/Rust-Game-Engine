//! Native painting and query API.
use super::generation::bounds_of;
use super::state::Foliages;
use super::sync::sync_foliage;
use super::{FoliageStatus, install, invalid};
use crate::Result;
use crate::world::foliage::assets::mapped;
use crate::world::foliage::component::FoliageComponent;
use crate::world::foliage::ground;
use bevy_ecs::prelude::*;
use engine_foliage::{Brush, FoliageField, FoliageType, PaintContext, PaintOp, PaintReport};
use std::sync::Arc;

/// Paints into the live instances of `entity` (stroke centre and radius in world units).
/// Edits last until the foliage regenerates; [`export_asset`] serializes them.
///
/// # Errors
///
/// `foliage.component.missing` without an `engine.Foliage`; the component's validation errors
/// (`foliage.component.invalid` or a type error); `scene.transform.invalid` for an unresolvable
/// transform; `foliage.ground.*` when the ground cannot be resolved; `foliage.state.missing`
/// when the entity could not be synced; and the errors of the paint operation.
pub fn paint(
    world: &mut World,
    entity: Entity,
    brush: &Brush,
    op: PaintOp,
    seed: u64,
) -> Result<PaintReport> {
    let component = world
        .get::<FoliageComponent>(entity)
        .cloned()
        .ok_or_else(|| invalid("foliage.component.missing", "Entity has no engine.Foliage"))?;
    component.validate()?;
    if !world.contains_resource::<Foliages>() {
        install(world);
    }
    if !world.resource::<Foliages>().states.contains_key(&entity) {
        sync_foliage(world)?;
    }
    let bounds = bounds_of(world, entity, &component)?;
    let ground = ground::resolve(world, &component)?;
    let mut state = world
        .resource_mut::<Foliages>()
        .states
        .remove(&entity)
        .ok_or_else(|| {
            invalid(
                "foliage.state.missing",
                "The foliage has not been synced yet",
            )
        })?;
    let types = state.types.clone();
    let origin = crate::world::coordinates::origin(world);
    let ctx = PaintContext {
        surface: &*ground.surface,
        bounds,
        zones: &component.exclusion_zones,
        holes: ground.holes(),
        max_instances: component.max_instances as usize,
        origin: [origin[0], origin[2]],
    };
    let result = engine_foliage::paint(
        Arc::make_mut(&mut state.field),
        &types,
        &ctx,
        brush,
        op,
        seed,
    )
    .map_err(mapped);
    world
        .resource_mut::<Foliages>()
        .states
        .insert(entity, state);
    result
}

/// The live instances (loading or generating them first if the foliage has not been synced).
///
/// # Errors
///
/// `foliage.state.missing` when the entity has no foliage state after syncing (no
/// `engine.Foliage`, over the capacity or without a registered authored id).
///
/// # Panics
///
/// When [`install`](crate::world::foliage::install) did not run on `world`.
pub fn field(world: &mut World, entity: Entity) -> Result<Arc<FoliageField>> {
    if !world
        .get_resource::<Foliages>()
        .is_some_and(|f| f.states.contains_key(&entity))
    {
        sync_foliage(world)?;
    }
    world
        .resource::<Foliages>()
        .states
        .get(&entity)
        .map(|s| s.field.clone())
        .ok_or_else(|| invalid("foliage.state.missing", "The entity has no foliage state"))
}

/// The effective types (generated mode: the component's; asset mode: the asset's with the
/// component's overrides).
pub fn types(world: &World, entity: Entity) -> Option<Vec<FoliageType>> {
    world
        .get_resource::<Foliages>()?
        .states
        .get(&entity)
        .map(|s| s.types.clone())
}

/// The live instances as `.foliage` file bytes (write them to the asset to keep edits).
/// Positions are written in absolute coordinates (`WorldOrigin.offset + local`).
///
/// # Errors
///
/// As [`field`], and the errors of encoding the `.foliage` file or of building its
/// absolute-space copy.
///
/// # Panics
///
/// As [`field`].
pub fn export_asset(world: &mut World, entity: Entity) -> Result<Vec<u8>> {
    let field = field(world, entity)?;
    let types = types(world, entity).unwrap_or_default();
    let offset = crate::world::coordinates::origin(world);
    if offset == [0.0; 3] {
        return engine_foliage::asset::encode(&types, &field).map_err(mapped);
    }
    let mut absolute = FoliageField::new(field.cell_size()).map_err(mapped)?;
    absolute
        .extend(field.iter().map(|instance| {
            let mut instance = *instance;
            for (value, offset) in instance.position.iter_mut().zip(offset) {
                *value = (f64::from(*value) + offset) as f32;
            }
            instance
        }))
        .map_err(mapped)?;
    engine_foliage::asset::encode(&types, &absolute).map_err(mapped)
}

/// Counts for telemetry and tests; `None` before the entity's first sync.
pub fn status(world: &World, entity: Entity) -> Option<FoliageStatus> {
    let state = world.get_resource::<Foliages>()?.states.get(&entity)?;
    let counts = state.field.counts_per_type(state.types.len());
    Some(FoliageStatus {
        instances: state.field.len(),
        cells: state.field.cell_count(),
        revision: state.field.revision(),
        per_type: state
            .types
            .iter()
            .map(|t| t.name.clone())
            .zip(counts)
            .collect(),
        render_path: state.render_path,
        cluster_entities: state.cpu.cluster_count(),
        cpu_vertices: state.cpu.vertices,
        cluster_levels: state.cpu.levels,
        budget_limited: state.cpu.budget_limited,
        attempts: state.attempts,
        scatter: state.scatter.clone(),
        ground: state.ground_label.clone(),
        diagnostics: state.diagnostics.clone(),
        notes: state.notes.clone(),
    })
}
