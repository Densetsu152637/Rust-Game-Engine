//! Kernel: authored entities into the ECS world. Imports only core-layer modules
//! (`scripts/ci/check-project-layers.sh`).
use crate::{
    Result, gameplay2d,
    runtime::{AuthoredId, EntityLookup},
    schema::{Scene, SceneEntity},
};
use bevy_ecs::prelude::{Entity, World};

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
    if let Some(value) = &c.camera3d {
        e.insert(value.clone());
    } else {
        e.remove::<crate::rendering3d::Camera3D>();
    }
    if let Some(value) = &c.material {
        e.insert(value.clone());
    } else {
        e.remove::<crate::rendering3d::MeshMaterial>();
    }
    if let Some(value) = &c.directional_light {
        e.insert(value.clone());
    } else {
        e.remove::<crate::lights::DirectionalLight>();
    }
    if let Some(value) = &c.point_light {
        e.insert(value.clone());
    } else {
        e.remove::<crate::lights::PointLight>();
    }
    if let Some(value) = &c.spot_light {
        e.insert(value.clone());
    } else {
        e.remove::<crate::lights::SpotLight>();
    }
    if let Some(value) = &c.area_light {
        e.insert(value.clone());
    } else {
        e.remove::<crate::lights::AreaLight>();
    }
    if let Some(value) = &c.post_process {
        e.insert(value.clone());
    } else {
        e.remove::<crate::post::PostProcess>();
    }
    if let Some(value) = &c.post_process_volume {
        e.insert(value.clone());
    } else {
        e.remove::<crate::post::PostProcessVolume>();
    }
    if let Some(value) = &c.ray_tracing {
        e.insert(value.clone());
    } else {
        e.remove::<crate::raytracing::RayTracing>();
    }
    if let Some(value) = &c.particle_emitter {
        e.insert(value.clone());
    } else {
        e.remove::<crate::particles::ParticleEmitter>();
    }
    if let Some(parent) = &authored.parent {
        e.insert(crate::Parent(parent.clone()));
    } else {
        e.remove::<crate::Parent>();
    }
    e.insert(crate::catalog::DynamicComponents(c.custom.clone()));
    if let Some(bindings) = &c.event_bindings {
        e.insert(bindings.clone());
    } else {
        e.remove::<crate::EventBindings>();
    }
    if let Some(v) = &c.transform {
        e.insert(v.clone());
    }
    if let Some(v) = &c.script {
        e.insert(v.clone());
    }
    if let Some(v) = &c.mesh_renderer {
        e.insert(v.clone());
    }
    if let Some(v) = &c.mesh_lods {
        e.insert(v.clone());
    } else {
        e.remove::<crate::rendering3d::MeshLods>();
    }
    if let Some(v) = &c.hiz_occluder {
        e.insert(v.clone());
    } else {
        e.remove::<crate::rendering3d::HiZOccluder>();
    }
    if let Some(v) = &c.mesh_lightmap {
        e.insert(v.clone());
    } else {
        e.remove::<crate::rendering3d::MeshLightmap>();
    }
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
