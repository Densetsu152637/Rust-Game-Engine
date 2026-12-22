//! CPU fallback chunk entities: LOD selection, morph classes and chunk meshes.
use super::state::{Chunk, Cpu, MorphClass, State};
use crate::content::{Mesh, Vertex};
use crate::runtime::AuthoredId;
use crate::world::terrain::assets::mapped;
use crate::world::terrain::component::{TerrainChunk, TerrainComponent, TerrainGenerated};
use crate::{GeometryOverride, MeshRenderer, Parent, Result, Transform};
use bevy_ecs::prelude::*;
use engine_terrain::lod::NO_MORPH;
use engine_terrain::{Heightfield, LodLayout, LodViewer, NodeKey, SelectedNode, build_chunk_mesh};
use glam::{Vec2, Vec3};
use std::collections::BTreeSet;
use std::sync::Arc;

fn morph_class(layout: &LodLayout, node: &SelectedNode, viewer: &LodViewer) -> MorphClass {
    if node.morph[0] >= NO_MORPH {
        return MorphClass::Unmorphed;
    }
    let rect = layout.node_samples(node.key);
    let s = layout.spacing();
    let lo = Vec2::new(rect.min[0] as f32 * s, rect.min[1] as f32 * s);
    let hi = Vec2::new((rect.max[0] - 1) as f32 * s, (rect.max[1] - 1) as f32 * s);
    let p = Vec2::new(viewer.position.x, viewer.position.z);
    let near = (lo - p).max(p - hi).max(Vec2::ZERO).length();
    let far = (p - lo).abs().max((hi - p).abs()).length();
    let g2 = viewer.gap * viewer.gap;
    let (near, far) = ((near * near + g2).sqrt(), (far * far + g2).sqrt());
    if far <= node.morph[0] {
        MorphClass::Unmorphed
    } else if near >= node.morph[1] {
        MorphClass::Full
    } else {
        MorphClass::Partial
    }
}

fn chunk_mesh(
    field: &Heightfield,
    layout: &LodLayout,
    node: &SelectedNode,
    viewer: &LodViewer,
) -> Mesh {
    let data = build_chunk_mesh(field, layout, node, viewer);
    Mesh {
        normals: data.normals,
        uv2: Vec::new(),
        vertices: data
            .positions
            .iter()
            .zip(&data.uvs)
            .zip(&data.colors)
            .map(|((p, uv), color)| Vertex {
                position: *p,
                uv: *uv,
                color: *color,
            })
            .collect(),
        indices: data.indices,
    }
}

/// Drops the chunks and restarts the CPU state when the LOD settings changed (or on first use).
fn reset_cpu(
    world: &mut World,
    component: &TerrainComponent,
    state: &mut State,
    field: &Heightfield,
) -> Result<()> {
    if state.cpu.as_ref().is_none_or(|c| c.lod != component.lod) {
        for (_, chunk) in std::mem::take(&mut state.chunks) {
            world.despawn(chunk.entity);
        }
        state.cpu = Some(Cpu {
            lod: component.lod,
            layout: LodLayout::for_heightfield(field, &component.lod).map_err(mapped)?,
            viewer: None,
            revision: field.revision(),
            pending: None,
            nodes: 0,
            histogram: Vec::new(),
            budget_limited: false,
        });
    }
    Ok(())
}

/// Puts `geometry` on the `existing` chunk entity, or spawns the chunk entity of node `key`.
fn place_chunk(
    world: &mut World,
    existing: Option<Entity>,
    entity: Entity,
    owner: &str,
    key: NodeKey,
    geometry: GeometryOverride,
) -> Entity {
    let marker = TerrainChunk {
        owner: entity,
        node: key,
    };
    match existing {
        Some(spawned) => {
            world.entity_mut(spawned).insert(geometry);
            spawned
        }
        None => {
            let name = format!("terrain:{owner}/chunk/{}/{},{}", key.level, key.x, key.z);
            world
                .spawn((
                    AuthoredId {
                        id: name.clone(),
                        name,
                    },
                    Transform::default(),
                    Parent(owner.to_owned()),
                    MeshRenderer {
                        version: 1,
                        mesh: String::new(),
                        texture: None,
                    },
                    geometry,
                    marker,
                    TerrainGenerated { owner: entity },
                ))
                .id()
        }
    }
}

#[allow(clippy::expect_used)] // Invariant: `reset_cpu` leaves `state.cpu` set.
pub(super) fn sync_chunks(
    world: &mut World,
    entity: Entity,
    owner: &str,
    component: &TerrainComponent,
    state: &mut State,
    viewer: Option<Vec3>,
) -> Result<()> {
    let field = state.field.clone();
    reset_cpu(world, component, state, &field)?;
    let cpu = state.cpu.as_mut().expect("created above");
    // Without a camera the viewer sits far above the centre: only coarse nodes are drawn.
    let extent = field.extent();
    let position = viewer.unwrap_or(Vec3::new(
        extent[0] * 0.5,
        field.height_range()[1] + 1.0e6,
        extent[1] * 0.5,
    ));
    let threshold = if component.update_distance > 0.0 {
        component.update_distance
    } else {
        field.spacing()
    };
    let revision_changed = cpu.revision != field.revision();
    let moved = cpu
        .viewer
        .is_none_or(|last| last.distance(position) >= threshold);
    if !moved && !revision_changed && !state.chunks.is_empty() {
        return Ok(());
    }
    let selection = cpu.layout.select(position, field.height_range());
    let mut wanted = BTreeSet::new();
    for node in &selection.nodes {
        wanted.insert(node.key);
        let class = morph_class(&cpu.layout, node, &selection.viewer);
        let edited = cpu
            .pending
            .is_some_and(|region| region.intersects(&cpu.layout.node_samples(node.key)));
        if let Some(chunk) = state.chunks.get(&node.key)
            && chunk.morph == class
            && class != MorphClass::Partial
            && !edited
        {
            continue;
        }
        let mesh = chunk_mesh(&field, &cpu.layout, node, &selection.viewer);
        let (vertices, triangles) = (mesh.vertices.len(), mesh.indices.len() / 3);
        let geometry = GeometryOverride(Arc::new(mesh));
        let existing = state.chunks.get(&node.key).map(|chunk| chunk.entity);
        let spawned = place_chunk(world, existing, entity, owner, node.key, geometry);
        state.chunks.insert(
            node.key,
            Chunk {
                entity: spawned,
                morph: class,
                vertices,
                triangles,
            },
        );
    }
    let gone: Vec<NodeKey> = state
        .chunks
        .keys()
        .filter(|k| !wanted.contains(k))
        .copied()
        .collect();
    for key in gone {
        if let Some(chunk) = state.chunks.remove(&key) {
            world.despawn(chunk.entity);
        }
    }
    cpu.viewer = Some(position);
    cpu.revision = field.revision();
    cpu.pending = None;
    cpu.nodes = selection.nodes.len();
    cpu.histogram = selection.level_histogram(cpu.layout.levels());
    cpu.budget_limited = selection.budget_limited;
    Ok(())
}
