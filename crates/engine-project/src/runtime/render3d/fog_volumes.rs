//! Extraction of the `FogVolume` components.
use super::entity_key;
use crate::rendering3d::{FogVolume, FogVolumeInstance3D, MAX_FOG_VOLUMES};
use crate::{Error, Result, Transform};
use bevy_ecs::prelude::World;

/// Whether the world has an enabled fog volume: the frames that make the renderer turn
/// `engine.fog` on.
pub(super) fn any_enabled(world: &World) -> bool {
    crate::walk::with::<FogVolume>(world)
        .any(|entity| entity.get::<FogVolume>().is_some_and(|v| v.enabled))
}

/// The enabled fog volumes in stable entity ID order, with validated values and world
/// transforms.
///
/// # Errors
///
/// `fog_volume.invalid`, `render.fog_volume.transform` for a missing or collapsed
/// `Transform`, the errors of resolving it, and `render.fog_volume.limit` for more than
/// [`MAX_FOG_VOLUMES`].
pub(super) fn extract(world: &World) -> Result<Vec<FogVolumeInstance3D>> {
    let mut volumes = Vec::new();
    for entity in crate::walk::with::<FogVolume>(world) {
        let Some(volume) = entity.get::<FogVolume>().filter(|volume| volume.enabled) else {
            continue;
        };
        volume.validate()?;
        let id = entity_key(&entity);
        if entity.get::<Transform>().is_none() {
            return Err(Error::new(
                "render.fog_volume.transform",
                format!("{id}: FogVolume requires Transform"),
            ));
        }
        let instance = FogVolumeInstance3D {
            id,
            volume: volume.clone(),
            world: crate::world_transform(world, entity.id())?.matrix,
        };
        instance.world_from_unit()?;
        volumes.push(instance);
    }
    if volumes.len() > MAX_FOG_VOLUMES {
        return Err(Error::new(
            "render.fog_volume.limit",
            format!(
                "at most {MAX_FOG_VOLUMES} enabled FogVolumes; found {}",
                volumes.len()
            ),
        ));
    }
    volumes.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(volumes)
}
