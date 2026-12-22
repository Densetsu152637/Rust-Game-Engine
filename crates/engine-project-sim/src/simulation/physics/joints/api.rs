//! Native joint API: authoring, motors, break limits and readouts.
use super::config::Config;
use super::sync::joint_id;
use super::{BrokenJoint, JointMotor, JointReadout, JointStatus, PhysicsJoint2D, PhysicsJoint3D};
use crate::Result;
use crate::simulation::invalid;
use crate::simulation::physics::{Dimension, service};
use bevy_ecs::prelude::*;
use engine_physics::JointBroken;
use glam::Vec3;

/// Adds (or replaces) an `engine.PhysicsJoint2D` on `entity` after validating it. The
/// constraint is created on the next simulation sync.
///
/// # Errors
/// Returns an error when the joint is invalid or the entity does not exist.
pub fn add_joint_2d(world: &mut World, entity: Entity, joint: PhysicsJoint2D) -> Result<()> {
    joint.check()?;
    world
        .get_entity_mut(entity)
        .map_err(|_| invalid("Entity does not exist"))?
        .insert(joint);
    Ok(())
}
/// Adds (or replaces) an `engine.PhysicsJoint3D` on `entity` after validating it.
///
/// # Errors
/// Returns an error when the joint is invalid or the entity does not exist.
pub fn add_joint_3d(world: &mut World, entity: Entity, joint: PhysicsJoint3D) -> Result<()> {
    joint.check()?;
    world
        .get_entity_mut(entity)
        .map_err(|_| invalid("Entity does not exist"))?
        .insert(joint);
    Ok(())
}
/// Removes the joint component of `dimension`; returns whether one existed. The constraint
/// disappears on the next sync.
pub fn remove_joint(world: &mut World, entity: Entity, dimension: Dimension) -> bool {
    let Ok(mut entity) = world.get_entity_mut(entity) else {
        return false;
    };
    match dimension {
        Dimension::Two => entity.take::<PhysicsJoint2D>().is_some(),
        Dimension::Three => entity.take::<PhysicsJoint3D>().is_some(),
    }
}
fn edit_motors<C: Config>(
    world: &mut World,
    entity: Entity,
    edit: impl FnOnce(&mut Vec<JointMotor>),
) -> Result<()> {
    let mut component = world
        .get_mut::<C>(entity)
        .ok_or_else(|| invalid("Entity has no joint component of that dimension"))?;
    let mut next = component.clone();
    edit(next.motors_mut());
    next.check()?;
    *component = next;
    Ok(())
}
/// Adds or replaces the motor on `motor.axis` of an authored joint. The change is applied
/// in place (no rebuild) on the next simulation sync.
///
/// # Errors
/// Returns an error when the entity has no joint of that dimension or the edited joint is
/// invalid.
pub fn set_joint_motor(
    world: &mut World,
    entity: Entity,
    dimension: Dimension,
    motor: JointMotor,
) -> Result<()> {
    let edit = |motors: &mut Vec<JointMotor>| match motors.iter_mut().find(|m| m.axis == motor.axis)
    {
        Some(existing) => *existing = motor.clone(),
        None => motors.push(motor.clone()),
    };
    match dimension {
        Dimension::Two => edit_motors::<PhysicsJoint2D>(world, entity, edit),
        Dimension::Three => edit_motors::<PhysicsJoint3D>(world, entity, edit),
    }
}
/// Removes the motor on `axis`, if any.
///
/// # Errors
/// Returns an error when the entity has no joint of that dimension or the edited joint is
/// invalid.
pub fn clear_joint_motor(
    world: &mut World,
    entity: Entity,
    dimension: Dimension,
    axis: &str,
) -> Result<()> {
    let edit = |motors: &mut Vec<JointMotor>| motors.retain(|m| m.axis != axis);
    match dimension {
        Dimension::Two => edit_motors::<PhysicsJoint2D>(world, entity, edit),
        Dimension::Three => edit_motors::<PhysicsJoint3D>(world, entity, edit),
    }
}
/// Whether the authored joint is live, broken or not simulated.
///
/// # Errors
/// Returns an error when physics services are disabled.
pub fn joint_status(world: &World, entity: Entity, dimension: Dimension) -> Result<JointStatus> {
    let physics = service(world)?;
    let id = joint_id(entity);
    let (live, broken) = match dimension {
        Dimension::Two => (
            physics.worlds.two.has_joint(id),
            physics.worlds.two.broken_joint(id),
        ),
        Dimension::Three => (
            physics.worlds.three.has_joint(id),
            physics.worlds.three.broken_joint(id),
        ),
    };
    Ok(if live {
        JointStatus::Active
    } else if let Some(event) = broken {
        JointStatus::Broken {
            force: event.force,
            torque: event.torque,
        }
    } else {
        JointStatus::Inactive
    })
}
/// Relative pose and load of a live joint (see [`JointReadout`]).
///
/// # Errors
/// Returns an error when physics services are disabled or the joint is not live.
pub fn joint_state(world: &World, entity: Entity, dimension: Dimension) -> Result<JointReadout> {
    let physics = service(world)?;
    let id = joint_id(entity);
    let missing = || invalid("Joint is not live in the simulation");
    Ok(match dimension {
        Dimension::Two => {
            let s = physics.worlds.two.joint_state(id).ok_or_else(missing)?;
            JointReadout {
                dimension,
                position: Vec3::new(s.position[0], s.position[1], 0.),
                angles: Vec3::new(0., 0., s.angles),
                force: Vec3::new(s.force[0], s.force[1], 0.),
                torque: Vec3::new(0., 0., s.torque),
            }
        }
        Dimension::Three => {
            let s = physics.worlds.three.joint_state(id).ok_or_else(missing)?;
            JointReadout {
                dimension,
                position: Vec3::from(s.position),
                angles: Vec3::from(s.angles),
                force: Vec3::from(s.force),
                torque: Vec3::from(s.torque),
            }
        }
    })
}
/// Every joint that broke and has not been re-created, by entity (2D before 3D, ascending).
///
/// # Errors
/// Returns an error when physics services are disabled.
pub fn broken_joints(world: &World) -> Result<Vec<BrokenJoint>> {
    let physics = service(world)?;
    let convert = |dimension, events: Vec<JointBroken>| {
        events
            .into_iter()
            .filter_map(move |event| {
                Some(BrokenJoint {
                    entity: Entity::try_from_bits(event.id)?,
                    dimension,
                    force: event.force,
                    torque: event.torque,
                })
            })
            .collect::<Vec<_>>()
    };
    let mut result = convert(Dimension::Two, physics.worlds.two.broken_joints());
    result.extend(convert(
        Dimension::Three,
        physics.worlds.three.broken_joints(),
    ));
    Ok(result)
}
/// Replaces the break thresholds of an authored joint (`None` disables a threshold).
///
/// # Errors
/// Returns an error when the entity has no joint of that dimension or a threshold is
/// invalid.
pub fn set_joint_break_limits(
    world: &mut World,
    entity: Entity,
    dimension: Dimension,
    force: Option<f32>,
    torque: Option<f32>,
) -> Result<()> {
    fn edit<C: Config>(
        world: &mut World,
        entity: Entity,
        apply: impl FnOnce(&mut C),
    ) -> Result<()> {
        let mut component = world
            .get_mut::<C>(entity)
            .ok_or_else(|| invalid("Entity has no joint component of that dimension"))?;
        let mut next = component.clone();
        apply(&mut next);
        next.check()?;
        *component = next;
        Ok(())
    }
    match dimension {
        Dimension::Two => edit::<PhysicsJoint2D>(world, entity, |c| {
            c.break_force = force;
            c.break_torque = torque;
        }),
        Dimension::Three => edit::<PhysicsJoint3D>(world, entity, |c| {
            c.break_force = force;
            c.break_torque = torque;
        }),
    }
}
