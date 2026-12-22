//! Incremental sync of the RT scene from the frame's meshes.

use super::shared::Shared;
use super::{CASTER_MASK, VISIBLE_MASK};
use engine_project::content::Mesh;
use engine_project::rendering3d::SceneRenderFrame;
use engine_render_rt::{
    InstanceId, MeshId, RtCommitStats, RtDevice, RtIndices, RtInstanceDesc, RtMaterial,
    RtMaterialTable, RtMeshData, RtScene, RtSceneLimits,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The meshes by the address of their `Arc`, which the entry keeps alive.
type Meshes = HashMap<usize, (Arc<Mesh>, MeshId)>;

impl Shared {
    pub(super) fn sync_scene(&mut self, frame: &SceneRenderFrame) {
        let Some(rt) = self.rt.clone() else {
            return;
        };
        if self.scene.is_none() {
            match RtScene::new(&rt, RtSceneLimits::for_device(rt.limits())) {
                Ok(scene) => self.scene = Some(scene),
                Err(error) => {
                    self.sync_error = Some(error.to_string());
                    return;
                }
            }
        }
        self.sync_error = None;
        self.last_commit = RtCommitStats::default();
        #[allow(clippy::expect_used)] // Invariant: filled above.
        let scene = self.scene.as_mut().expect("created above");
        let (live, descs, materials) =
            collect_draws(scene, &mut self.meshes, &mut self.sync_error, frame);
        sync_instances(scene, &mut self.instances, &descs, &mut self.sync_error);
        remove_dead_meshes(scene, &mut self.meshes, &live);
        sync_materials(
            &rt,
            &mut self.materials,
            &mut self.material_values,
            materials,
            &mut self.sync_error,
        );
        if scene.is_dirty() {
            match scene.commit() {
                Ok(stats) => self.last_commit = stats,
                Err(error) => self.sync_error = Some(format!("commit: {error}")),
            }
        }
    }
}

/// Add the frame's new opaque meshes and describe one instance per draw;
/// returns the keys of the meshes in use, the instances and their materials.
fn collect_draws(
    scene: &mut RtScene,
    meshes: &mut Meshes,
    sync_error: &mut Option<String>,
    frame: &SceneRenderFrame,
) -> (HashSet<usize>, Vec<RtInstanceDesc>, Vec<RtMaterial>) {
    let mut live = HashSet::new();
    let mut descs = Vec::new();
    let mut materials = Vec::new();
    for draw in frame.meshes.iter().filter(|d| {
        !d.material.transparent && !d.mesh.vertices.is_empty() && !d.mesh.indices.is_empty()
    }) {
        let key = Arc::as_ptr(&draw.mesh) as usize;
        let id = match meshes.get(&key) {
            Some((_, id)) => *id,
            None => {
                let positions: Vec<[f32; 3]> =
                    draw.mesh.vertices.iter().map(|v| v.position).collect();
                let normals = (draw.mesh.normals.len() == positions.len())
                    .then_some(draw.mesh.normals.as_slice());
                match scene.add_mesh(&RtMeshData {
                    positions: &positions,
                    indices: RtIndices::U32(&draw.mesh.indices),
                    normals,
                }) {
                    Ok(id) => {
                        meshes.insert(key, (draw.mesh.clone(), id));
                        id
                    }
                    Err(error) => {
                        *sync_error = Some(format!("mesh of draw {}: {error}", draw.id));
                        continue;
                    }
                }
            }
        };
        live.insert(key);
        let tint = [
            draw.material.tint[0],
            draw.material.tint[1],
            draw.material.tint[2],
        ];
        materials.push(RtMaterial {
            albedo: tint,
            // Unlit materials show their colour regardless of light.
            emissive: if draw.material.unlit { tint } else { [0.0; 3] },
        });
        let m = draw.model;
        descs.push(RtInstanceDesc {
            mesh: id,
            transform: [
                m[0][0], m[1][0], m[2][0], m[3][0], //
                m[0][1], m[1][1], m[2][1], m[3][1], //
                m[0][2], m[1][2], m[2][2], m[3][2],
            ],
            mask: VISIBLE_MASK
                | if draw.material.cast_shadows {
                    CASTER_MASK
                } else {
                    0
                },
            custom_index: 0,
            material_index: (materials.len() - 1) as u32,
        });
    }
    (live, descs, materials)
}

/// Make the scene's instances match `descs`, in order.
fn sync_instances(
    scene: &mut RtScene,
    instances: &mut Vec<InstanceId>,
    descs: &[RtInstanceDesc],
    sync_error: &mut Option<String>,
) {
    for (index, desc) in descs.iter().enumerate() {
        let result = match instances.get(index) {
            Some(&id) if scene.instance(id) == Some(desc) => Ok(()),
            Some(&id) => scene.set_instance(id, desc),
            None => scene.add_instance(desc).map(|id| instances.push(id)),
        };
        if let Err(error) = result {
            *sync_error = Some(format!("instance {index}: {error}"));
        }
    }
    while instances.len() > descs.len() {
        #[allow(clippy::expect_used)] // Invariant: the loop condition.
        let id = instances.pop().expect("longer than descs");
        if let Err(error) = scene.remove_instance(id) {
            *sync_error = Some(error.to_string());
        }
    }
}

/// Drop the meshes no draw uses any more.
fn remove_dead_meshes(scene: &mut RtScene, meshes: &mut Meshes, live: &HashSet<usize>) {
    let dead: Vec<usize> = meshes
        .keys()
        .filter(|key| !live.contains(key))
        .copied()
        .collect();
    for key in dead {
        if let Some((_, id)) = meshes.get(&key)
            && scene.remove_mesh(*id).is_ok()
        {
            meshes.remove(&key);
        }
    }
}

/// Rebuild the material table when the materials changed.
fn sync_materials(
    rt: &RtDevice,
    table_slot: &mut Option<RtMaterialTable>,
    values: &mut Vec<RtMaterial>,
    mut materials: Vec<RtMaterial>,
    sync_error: &mut Option<String>,
) {
    if materials.is_empty() {
        materials.push(RtMaterial {
            albedo: [0.0; 3],
            emissive: [0.0; 3],
        });
    }
    if table_slot.is_none() || materials != *values {
        match RtMaterialTable::new(rt, &materials) {
            Ok(table) => {
                *table_slot = Some(table);
                *values = materials;
            }
            Err(error) => *sync_error = Some(format!("materials: {error}")),
        }
    }
}
