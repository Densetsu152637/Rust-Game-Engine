//! Reads the bone hierarchy and world poses of a ragdoll from the ECS world.
use super::Ragdoll;
use crate::Result;
use crate::simulation::{decompose, invalid};
use bevy_ecs::prelude::*;
use glam::{Mat4, Quat, Vec3};
use std::collections::BTreeMap;

pub(super) enum Resolution {
    Inactive(String),
    Bones(Vec<Entity>),
}

pub(super) fn resolve(world: &World, config: &Ragdoll) -> Result<Resolution> {
    let mut entities = vec![];
    for bone in &config.bones {
        match crate::services::find_entity(world, &bone.bone) {
            Some(e) if world.get::<crate::Transform>(e).is_some() => entities.push(e),
            Some(_) => {
                return Err(invalid(format!(
                    "Ragdoll bone {} requires Transform",
                    bone.bone
                )));
            }
            None => {
                return Ok(Resolution::Inactive(format!(
                    "bone {} does not exist",
                    bone.bone
                )));
            }
        }
    }
    Ok(Resolution::Bones(entities))
}

/// Parent bone of each bone: the direct entity parent, which must be a bone if any ancestor is.
pub(super) fn bone_parents(world: &World, entities: &[Entity]) -> Result<Vec<Option<usize>>> {
    let index: BTreeMap<Entity, usize> =
        entities.iter().enumerate().map(|(i, e)| (*e, i)).collect();
    entities
        .iter()
        .map(|entity| {
            let mut current = *entity;
            let mut direct = true;
            for _ in 0..256 {
                let Some(parent) = world.get::<crate::Parent>(current) else {
                    return Ok(None);
                };
                let Some(next) = crate::services::find_entity(world, &parent.0) else {
                    return Ok(None);
                };
                if let Some(&p) = index.get(&next) {
                    return if direct {
                        Ok(Some(p))
                    } else {
                        Err(invalid(
                            "A non-bone entity sits between ragdoll bones; list it as a bone",
                        ))
                    };
                }
                direct = false;
                current = next;
            }
            Err(invalid("Ragdoll bone hierarchy is too deep"))
        })
        .collect()
}

fn unit(scale: Vec3) -> bool {
    scale.abs_diff_eq(Vec3::ONE, 1e-3)
}

/// World pose of the entity above a root bone (identity without a parent).
pub(super) fn parent_world(world: &World, bone: Entity) -> Result<(Vec3, Quat)> {
    let Some(parent) = world
        .get::<crate::Parent>(bone)
        .and_then(|p| crate::services::find_entity(world, &p.0))
    else {
        return Ok((Vec3::ZERO, Quat::IDENTITY));
    };
    let matrix = Mat4::from_cols_array_2d(&crate::world_transform(world, parent)?.matrix);
    let (scale, rotation, position) = decompose(matrix)?;
    if !unit(scale) {
        return Err(invalid("Ragdoll requires unit world scale above the bones"));
    }
    Ok((position, rotation))
}

pub(super) fn transform_pose(world: &World, bone: Entity) -> Result<(Vec3, Quat)> {
    let t = world
        .get::<crate::Transform>(bone)
        .ok_or_else(|| invalid("Ragdoll bone lost its Transform"))?;
    if !unit(Vec3::from(t.scale)) {
        return Err(invalid("Ragdoll bones require unit scale"));
    }
    Ok((
        Vec3::from(t.position),
        Quat::from_array(t.rotation).normalize(),
    ))
}

pub(super) fn compose(parent: (Vec3, Quat), local: (Vec3, Quat)) -> (Vec3, Quat) {
    (
        parent.0 + parent.1 * local.0,
        (parent.1 * local.1).normalize(),
    )
}

pub(super) fn order_of(parents: &[Option<usize>]) -> Vec<usize> {
    let depth = |mut i: usize| {
        let mut d = 0;
        while let Some(p) = parents[i] {
            d += 1;
            i = p;
            if d > parents.len() {
                break;
            }
        }
        d
    };
    let mut order: Vec<usize> = (0..parents.len()).collect();
    order.sort_by_key(|i| (depth(*i), *i));
    order
}
