//! Prefab instantiation: re-identified copies of a prefab's entities.
use super::*;

/// Prefab entities re-identified with `prefix` and re-parented under `parent`; entity
/// references inside components follow the new ids. Shared with runtime PCG spawning.
#[doc(hidden)]
pub fn prefab_entities(
    project: &Project,
    prefab: Vec<SceneEntity>,
    prefix: &str,
    parent: Option<&str>,
) -> Vec<SceneEntity> {
    let ids: std::collections::BTreeMap<_, _> = prefab
        .iter()
        .map(|e| (e.id.clone(), format!("{prefix}{}", e.id)))
        .collect();
    let mut result = Vec::with_capacity(prefab.len());
    for mut entity in prefab {
        entity.id = ids[&entity.id].clone();
        entity.parent = entity
            .parent
            .map(|p| ids.get(&p).cloned().unwrap_or(p))
            .or_else(|| parent.map(str::to_owned));
        if let Some(camera) = &mut entity.components.camera_2d
            && let Some(follow) = &mut camera.follow
            && let Some(mapped) = ids.get(follow)
        {
            *follow = mapped.clone();
        }
        for (name, value) in &mut entity.components.custom {
            if name == "engine.AnimationPlayer"
                || name == "engine.AnimationGraphPlayer"
                || name == "engine.SequencePlayer"
                || name == "engine.SkinBinding"
            {
                crate::simulation::types::remap_animation_bindings(&mut value.data, &ids);
            }
            if let Some(descriptor) = project.component_catalog.0.get(name) {
                for pointer in &descriptor.entity_references {
                    if let Some(reference) = value.data.pointer_mut(pointer)
                        && let Some(mapped) = reference.as_str().and_then(|id| ids.get(id))
                    {
                        *reference = serde_json::Value::String(mapped.clone());
                    }
                }
            }
        }
        result.push(entity);
    }
    result
}
