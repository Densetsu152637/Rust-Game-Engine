//! Replica rules: the single-writer contract, component registration and the remote entities
//! mirrored from authored templates.
use super::{NetworkReplica, REPLICA_COMPONENT, ReplicaAuthority, components, error};
use crate::{
    Result, Scene, SceneEntity, Transform,
    runtime::{AuthoredId, EntityLookup, OwnedBy, ProjectResource},
};
use bevy_ecs::prelude::*;

pub(super) const POSE_WRITERS: &[&str] = &[
    "engine.PhysicsBody2D",
    "engine.PhysicsBody3D",
    "engine.AnimationPlayer",
    "engine.AnimationGraphPlayer",
    "engine.SequencePlayer",
    "engine.NavigationAgent",
    "engine.CrowdAgent",
];

/// Linear velocity of a replica, sent with its pose. The server reads it from
/// server-authoritative replicas; a client writes it onto its remote replicas. An entity
/// without it replicates as standing still.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NetworkVelocity(
    /// The `x`, `y` and `z` components.
    pub [f32; 3],
);

/// Registers the networking components' native adapters with `app`.
///
/// # Errors
///
/// `component.schema.invalid` when the app has no project, a networking component is not
/// declared as expected, or an adapter for it is already registered.
pub fn register(app: &mut engine_core::EngineApp) -> Result<()> {
    crate::register_component::<NetworkReplica>(app, REPLICA_COMPONENT, 1)?;
    components::register(app)
}
/// Whether `entity` is a [`NetworkReplica`] whose authority is [`ReplicaAuthority::Remote`].
#[must_use]
pub fn is_remote_replica(world: &World, entity: Entity) -> bool {
    world
        .get::<NetworkReplica>(entity)
        .is_some_and(|r| r.authority == ReplicaAuthority::Remote)
}

/// Conservative single-writer contract, also callable by other simulation adapters.
///
/// An entity without a [`NetworkReplica`] passes.
///
/// # Errors
///
/// `network.runtime.invalid` when a replica lacks an authored ID or `Transform` or has a
/// parent, or when a remote replica runs a script, is script-owned, has a physics, animation
/// or navigation pose writer, or parents another entity. Reading the entity's components can
/// also fail with their own codes, such as `component.schema.invalid`.
pub fn validate_replica(world: &World, entity: Entity) -> Result<()> {
    let Some(replica) = world.get::<NetworkReplica>(entity) else {
        return Ok(());
    };
    if world.get::<crate::Parent>(entity).is_some()
        || world.get::<Transform>(entity).is_none()
        || world.get::<AuthoredId>(entity).is_none()
    {
        return Err(error(
            "Network replicas require stable authored IDs and root-level Transform",
        ));
    }
    if replica.authority == ReplicaAuthority::Remote {
        if world.get::<crate::Script>(entity).is_some() || world.get::<OwnedBy>(entity).is_some() {
            return Err(error(
                "Remote replicas cannot run scripts or be script-owned",
            ));
        }
        let components = crate::catalog::snapshot(world, entity)?;
        if POSE_WRITERS
            .iter()
            .any(|name| components.contains_key(*name))
        {
            return Err(error(
                "Remote replica conflicts with physics, animation or navigation pose authority",
            ));
        }
        let id = &world
            .get::<AuthoredId>(entity)
            .ok_or_else(|| error("Missing replica ID"))?
            .id;
        if crate::walk::with::<crate::Parent>(world)
            .any(|e| e.get::<crate::Parent>().is_some_and(|p| p.0 == *id))
        {
            return Err(error("Remote replicas cannot parent local entities"));
        }
    }
    Ok(())
}

/// Validate before startup callbacks, as well as each tick after native changes.
///
/// # Errors
///
/// The first error of [`validate_replica`] over every replica.
pub fn validate(world: &World) -> Result<()> {
    for entity in
        crate::walk::with::<NetworkReplica>(world).filter(|e| e.contains::<NetworkReplica>())
    {
        validate_replica(world, entity.id())?;
    }
    Ok(())
}

/// Spawns a remote replica from its authored template.
pub(crate) fn spawn_remote(world: &mut World, template: &SceneEntity) -> Result<Entity> {
    let entity = crate::runtime::spawn(world, template);
    let project = world.resource::<ProjectResource>().0.clone();
    let mut scene: Scene = project.scene.clone();
    scene.entities = vec![template.clone()];
    crate::catalog::hydrate(world, &scene, &project.component_catalog)?;
    validate_replica(world, entity)?;
    Ok(entity)
}
/// Despawns a remote replica and forgets its lookup entry.
pub(crate) fn despawn_remote(world: &mut World, id: &str) -> Result<()> {
    if let Some(entity) = crate::services::find_entity(world, id) {
        if !is_remote_replica(world, entity) {
            return Err(error("Remote template ID now belongs to a local entity"));
        }
        validate_replica(world, entity)?;
        world.despawn(entity);
        world.resource_mut::<EntityLookup>().0.remove(id);
    }
    Ok(())
}
