//! Kernel: authored entities into the ECS world. Imports only core-layer modules
//! (`scripts/ci/check-project-layers.sh`).
use crate::{
    Result, gameplay2d,
    runtime::{AuthoredId, EntityLookup},
    schema::{Scene, SceneEntity},
};
use bevy_ecs::prelude::{Component, Entity, EntityWorldMut, World};

/// The collision set of a scene's colliders.
///
/// # Errors
/// The errors of resolving an entity's world transform.
#[doc(hidden)]
pub fn collision_from_scene(scene: &Scene) -> Result<gameplay2d::World> {
    let mut world = gameplay2d::World::default();
    for entity in &scene.entities {
        if let Some(collider) = &entity.components.collider_2d {
            world.upsert(
                entity.id.clone(),
                crate::transforms::collider_body(
                    crate::transforms::scene_world_transform(scene, &entity.id)?,
                    collider,
                ),
            )?;
        }
    }
    Ok(world)
}
/// Inserts a copy of `value`, or removes `T` when there is none.
fn set_or_remove<T: Component + Clone>(e: &mut EntityWorldMut<'_>, value: Option<&T>) {
    if let Some(value) = value {
        e.insert(value.clone());
    } else {
        e.remove::<T>();
    }
}

/// Inserts the authored components of `components` on `entity`.
///
/// # Panics
/// When `entity` does not exist in `world`.
#[doc(hidden)]
pub fn apply_components(world: &mut World, entity: Entity, authored: &SceneEntity) {
    let mut e = world.entity_mut(entity);
    e.insert(AuthoredId {
        id: authored.id.clone(),
        name: authored.name.clone(),
    });
    let c = &authored.components;
    set_or_remove::<crate::rendering3d::Camera3D>(&mut e, c.camera3d.as_ref());
    set_or_remove::<crate::rendering3d::MeshMaterial>(&mut e, c.material.as_ref());
    set_or_remove::<crate::lights::DirectionalLight>(&mut e, c.directional_light.as_ref());
    set_or_remove::<crate::lights::PointLight>(&mut e, c.point_light.as_ref());
    set_or_remove::<crate::lights::SpotLight>(&mut e, c.spot_light.as_ref());
    set_or_remove::<crate::lights::AreaLight>(&mut e, c.area_light.as_ref());
    set_or_remove::<crate::post::PostProcess>(&mut e, c.post_process.as_ref());
    set_or_remove::<crate::post::PostProcessVolume>(&mut e, c.post_process_volume.as_ref());
    set_or_remove::<crate::raytracing::RayTracing>(&mut e, c.ray_tracing.as_ref());
    set_or_remove::<crate::particles::ParticleEmitter>(&mut e, c.particle_emitter.as_ref());
    set_or_remove::<crate::rendering3d::FogVolume>(&mut e, c.fog_volume.as_ref());
    if let Some(parent) = &authored.parent {
        e.insert(crate::Parent(parent.clone()));
    } else {
        e.remove::<crate::Parent>();
    }
    e.insert(crate::catalog::DynamicComponents(c.custom.clone()));
    set_or_remove::<crate::EventBindings>(&mut e, c.event_bindings.as_ref());
    if let Some(v) = &c.transform {
        e.insert(v.clone());
    }
    if let Some(v) = &c.script {
        e.insert(v.clone());
    }
    if let Some(v) = &c.mesh_renderer {
        e.insert(v.clone());
    }
    set_or_remove::<crate::rendering3d::MeshLods>(&mut e, c.mesh_lods.as_ref());
    set_or_remove::<crate::rendering3d::HiZOccluder>(&mut e, c.hiz_occluder.as_ref());
    set_or_remove::<crate::rendering3d::MeshLightmap>(&mut e, c.mesh_lightmap.as_ref());
    set_or_remove::<crate::rendering3d::LightmapStatic>(&mut e, c.lightmap_static.as_ref());
    if let Some(v) = &c.sprite_renderer {
        e.insert(v.clone());
    }
    if let Some(v) = &c.camera_2d {
        e.insert(v.clone());
    }
    if let Some(v) = &c.collider_2d {
        e.insert(v.clone());
    }
}
/// Spawns one authored entity and indexes it by ID.
///
/// # Panics
/// When `world` has no [`EntityLookup`] resource.
#[doc(hidden)]
pub fn spawn(world: &mut World, authored: &SceneEntity) -> Entity {
    let entity = world.spawn_empty().id();
    apply_components(world, entity, authored);
    world
        .resource_mut::<EntityLookup>()
        .0
        .insert(authored.id.clone(), entity);
    entity
}
