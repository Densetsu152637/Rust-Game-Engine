//! Collider tiles (fixed heightfield bodies) in step with the heightfield.
use super::state::State;
use super::{MAX_COLLIDER_TILES, invalid};
use crate::runtime::AuthoredId;
use crate::simulation::physics::{BodyMaterial, Motion, PhysicsBody3D, Shape};
use crate::world::terrain::assets::mapped;
use crate::world::terrain::component::{
    TerrainColliderTile, TerrainCollision, TerrainComponent, TerrainGenerated,
};
use crate::{Parent, Result, Transform};
use bevy_ecs::prelude::*;
use engine_terrain::collision::{self, TileShape};

fn body(settings: &TerrainCollision, tile: &collision::CollisionTile) -> Option<PhysicsBody3D> {
    let material = BodyMaterial {
        friction: settings.friction,
        restitution: settings.restitution,
        layer: settings.layer,
        mask: settings.mask,
        ..BodyMaterial::default()
    };
    let base = PhysicsBody3D {
        motion: Motion::Fixed,
        material,
        ..PhysicsBody3D::default()
    };
    match &tile.shape {
        TileShape::HeightField {
            rows,
            columns,
            heights,
            size,
            holes,
        } => Some(PhysicsBody3D {
            shape: Shape::HeightField,
            heights: heights.clone(),
            heightfield_rows: *rows,
            heightfield_columns: *columns,
            heightfield_scale: [size[0], 1.0, size[1]],
            heightfield_holes: holes.clone(),
            ..base
        }),
        TileShape::Empty => None,
    }
}

pub(super) fn sync_collision(
    world: &mut World,
    entity: Entity,
    owner: &str,
    component: &TerrainComponent,
    state: &mut State,
) -> Result<()> {
    let settings = &component.collision;
    if !settings.enabled {
        for (_, (collider, _)) in std::mem::take(&mut state.colliders) {
            world.despawn(collider);
        }
        state.collision = Some(settings.clone());
        state.pending_collision = None;
        return Ok(());
    }
    let field = state.field.clone();
    let [nx, nz] = collision::tile_counts(&field, settings.tile_cells).map_err(mapped)?;
    if (nx * nz) as usize > MAX_COLLIDER_TILES {
        return Err(invalid(
            "terrain.collision.capacity",
            format!(
                "{} collider tiles exceed {MAX_COLLIDER_TILES}; raise collision.tile_cells",
                nx * nz
            ),
        ));
    }
    let tiles: Vec<[u32; 2]> = if state.collision.as_ref() != Some(settings) {
        for (_, (collider, _)) in std::mem::take(&mut state.colliders) {
            world.despawn(collider);
        }
        (0..nz).flat_map(|z| (0..nx).map(move |x| [x, z])).collect()
    } else if let Some(region) = state.pending_collision {
        collision::tiles_touching(&field, settings.tile_cells, region).map_err(mapped)?
    } else {
        return Ok(());
    };
    for key in tiles {
        let tile = collision::collision_tile(&field, settings.tile_cells, key).map_err(mapped)?;
        let Some(body) = body(settings, &tile) else {
            if let Some((collider, _)) = state.colliders.remove(&key) {
                world.despawn(collider);
            }
            continue;
        };
        let holed = !body.heightfield_holes.is_empty();
        let transform = Transform {
            position: [tile.center[0], 0.0, tile.center[1]],
            ..Transform::default()
        };
        match state.colliders.get_mut(&key) {
            Some((collider, mesh)) => {
                world.entity_mut(*collider).insert((body, transform));
                *mesh = holed;
            }
            None => {
                let name = format!("terrain:{owner}/collider/{},{}", key[0], key[1]);
                let spawned = world
                    .spawn((
                        AuthoredId {
                            id: name.clone(),
                            name,
                        },
                        transform,
                        Parent(owner.to_owned()),
                        body,
                        TerrainColliderTile {
                            owner: entity,
                            tile: key,
                        },
                        TerrainGenerated { owner: entity },
                    ))
                    .id();
                state.colliders.insert(key, (spawned, holed));
            }
        }
    }
    state.collision = Some(settings.clone());
    state.pending_collision = None;
    Ok(())
}
