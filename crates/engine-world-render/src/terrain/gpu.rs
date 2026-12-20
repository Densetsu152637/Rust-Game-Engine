//! GPU state of the terrain features: pipelines, per-terrain textures and bind groups, the
//! shared patch meshes, and per-view node selection.
mod pipelines;
mod upload;

use crate::WorldRenderError;
use bytemuck::{Pod, Zeroable};
use engine_core::Result;
use engine_project::world::terrain::{ResolvedLayer, TerrainRenderItem, TerrainRenderSet};
use engine_render_pipeline::{
    DrawStats, FeatureContext, FeatureSetup, GpuContext, GpuMesh, InstanceBatcher, ViewId,
    frustum_planes, sphere_in_frustum,
};
use engine_terrain::{Heightfield, LodLayout, LodSettings, LodViewer, MAX_LAYERS};
use glam::{Mat4, Vec3, Vec4};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

const SHADER: &str = include_str!("terrain.wgsl");
/// Edge of every layer albedo texture in the array.
pub const ALBEDO_SIZE: u32 = 256;
const ALBEDO_MIPS: u32 = 9;
const FEATURE: &str = "world.terrain";

/// Per-node instance data (`@location(4..=6)` of the terrain vertex shader).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct TerrainInstance {
    /// Origin sample x, origin sample z, step, level.
    pub node: [u32; 4],
    /// Morph start, morph end, viewer gap, 0.
    pub morph: [f32; 4],
    /// Terrain-local viewer position, 0.
    pub viewer: [f32; 4],
    /// Terrain-local viewer position and viewer gap of the view's previous frame (the
    /// geomorph of the motion pass); equal to `viewer` / the gap after a history reset.
    pub previous_viewer: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TerrainUniform {
    world_from_local: [[f32; 4]; 4],
    normal_from_local: [[f32; 4]; 4],
    previous_world_from_local: [[f32; 4]; 4],
    dims: [u32; 4],
    params: [f32; 4],
    tints: [[f32; 4]; MAX_LAYERS],
    layers: [[f32; 4]; MAX_LAYERS],
}

struct Prepared {
    layout: wgpu::BindGroupLayout,
    color: wgpu::RenderPipeline,
    normals: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    motion: wgpu::RenderPipeline,
    clamp: wgpu::Sampler,
    repeat: wgpu::Sampler,
    /// Shadow-view index, using dynamic offsets into the uniform buffer.
    shadow_indices: wgpu::BindGroup,
    shadow_index_stride: u32,
    _shadow_indices: wgpu::Buffer,
}

/// Which pass a node collection is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PassKind {
    /// Terrain depth into an allocated engine shadow tile.
    Shadow,
    /// Terrain normals into the normals target.
    Normals,
    /// The colour pass; advances the view's motion history.
    Color,
    /// Terrain motion vectors into the motion target.
    Motion,
}

/// Terrain-local viewer (xyz, gap) and transform of one view in one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
struct ViewerState {
    viewer: [f32; 4],
    world_from_local: [[f32; 4]; 4],
}

/// Motion history of one terrain in one view.
#[derive(Clone, Copy, Debug)]
struct History {
    previous: ViewerState,
    current: ViewerState,
}

#[derive(Clone, PartialEq)]
struct LayerKey {
    texture: Option<String>,
    image: usize,
}
fn layer_keys(layers: &[ResolvedLayer]) -> Vec<LayerKey> {
    layers
        .iter()
        .map(|l| LayerKey {
            texture: l.texture.clone(),
            image: l.image.as_ref().map_or(0, |i| Arc::as_ptr(i) as usize),
        })
        .collect()
}

struct GpuTerrain {
    field: Arc<Heightfield>,
    revision: u64,
    layers: Vec<LayerKey>,
    lod: LodSettings,
    layout: LodLayout,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
    _textures: Vec<wgpu::Texture>,
}

/// Counts of one collection pass.
pub(crate) struct FrameDraw {
    pub terrains: usize,
    pub nodes: usize,
    pub culled: usize,
    pub uploads: u64,
    pub notes: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Shared {
    prepared: Option<Prepared>,
    terrains: BTreeMap<String, GpuTerrain>,
    patches: HashMap<u32, Arc<GpuMesh>>,
    order: Vec<String>,
    history: HashMap<(ViewId, String), History>,
    shadowed: HashSet<ViewId>,
    /// Views whose colour pass drew terrain this frame (the motion pass runs only then).
    colored: HashSet<ViewId>,
}

/// One terrain seen from one view: what node culling and the instances need.
struct TerrainView<'a> {
    item: &'a TerrainRenderItem,
    world_from_local: Mat4,
    /// Terrain-local viewer position.
    viewer: Vec3,
    /// The viewer state of the view's previous frame (motion history).
    previous: ViewerState,
    /// Batch key: the terrain's index in the collection order, which the draw maps back to
    /// its bind group.
    order: u64,
}

/// Frustum-culls the nodes `terrain` selects for `view` and pushes the survivors into
/// `batcher` under `order`; returns how many it pushed and counts culled nodes in `frame`.
fn push_nodes(
    view: &TerrainView<'_>,
    terrain: &GpuTerrain,
    planes: &[Vec4; 6],
    patch: &Arc<GpuMesh>,
    batcher: &mut InstanceBatcher<TerrainInstance>,
    frame: &mut FrameDraw,
) -> usize {
    let (item, world_from_local, viewer) = (view.item, view.world_from_local, view.viewer);
    let range = item.field.height_range();
    let selection = terrain.layout.select(viewer, range);
    let scale = world_from_local
        .x_axis
        .truncate()
        .length()
        .max(world_from_local.y_axis.truncate().length())
        .max(world_from_local.z_axis.truncate().length());
    let s = item.field.spacing();
    let mut drawn = 0;
    for node in &selection.nodes {
        let rect = terrain.layout.node_samples(node.key);
        let lo = Vec3::new(rect.min[0] as f32 * s, range[0], rect.min[1] as f32 * s);
        let hi = Vec3::new(
            (rect.max[0] - 1) as f32 * s,
            range[1],
            (rect.max[1] - 1) as f32 * s,
        );
        let center = world_from_local.transform_point3((lo + hi) * 0.5);
        let radius = (hi - lo).length() * 0.5 * scale;
        if !sphere_in_frustum(planes, center, radius) {
            frame.culled += 1;
            continue;
        }
        batcher.push(
            patch,
            view.order,
            TerrainInstance {
                node: [node.origin[0], node.origin[1], node.step, node.key.level],
                morph: [node.morph[0], node.morph[1], selection.viewer.gap, 0.0],
                viewer: [viewer.x, viewer.y, viewer.z, 0.0],
                previous_viewer: view.previous.viewer,
            },
        );
        drawn += 1;
    }
    drawn
}

impl Shared {
    pub(crate) fn prepare(&mut self, setup: &FeatureSetup<'_>) -> Result<()> {
        self.prepared = Some(pipelines::prepared(setup)?);
        self.terrains.clear();
        self.patches.clear();
        self.order.clear();
        self.history.clear();
        self.shadowed.clear();
        self.colored.clear();
        Ok(())
    }

    fn patch(&mut self, gpu: &GpuContext, n: u32) -> Result<Arc<GpuMesh>> {
        if let Some(mesh) = self.patches.get(&n) {
            return Ok(mesh.clone());
        }
        let mesh = upload::patch_mesh(gpu, n)?;
        self.patches.insert(n, mesh.clone());
        Ok(mesh)
    }

    /// Uploads `item`'s textures when its heightfield or layers changed (returns whether it
    /// did) and writes its uniform with the view's previous transform.
    fn sync_terrain(
        &mut self,
        gpu: &GpuContext,
        item: &TerrainRenderItem,
        previous_world_from_local: [[f32; 4]; 4],
    ) -> Result<bool> {
        let prepared = self
            .prepared
            .as_ref()
            .ok_or(WorldRenderError::not_prepared(FEATURE))?;
        let keys = layer_keys(&item.layers);
        let current = self.terrains.get_mut(&item.id).filter(|t| {
            Arc::ptr_eq(&t.field, &item.field)
                && t.revision == item.field.revision()
                && t.layers == keys
        });
        let (terrain, fresh) = match current {
            Some(terrain) => (terrain, false),
            None => {
                let terrain = upload::upload(gpu, prepared, item, keys)?;
                let slot = match self.terrains.entry(item.id.clone()) {
                    std::collections::btree_map::Entry::Occupied(mut entry) => {
                        entry.insert(terrain);
                        entry.into_mut()
                    }
                    std::collections::btree_map::Entry::Vacant(entry) => entry.insert(terrain),
                };
                (slot, true)
            }
        };
        if terrain.lod != item.lod {
            terrain.layout = upload::lod_layout(item)?;
            terrain.lod = item.lod;
        }
        upload::write_uniform(gpu, terrain, item, previous_world_from_local);
        Ok(fresh)
    }

    /// The previous-frame viewer state of `item` in this view; the colour pass advances the
    /// view's motion history to `now`.
    fn advance_history(
        &mut self,
        key: (ViewId, String),
        now: ViewerState,
        kind: PassKind,
        reset: bool,
    ) -> ViewerState {
        match kind {
            PassKind::Color => {
                let previous = match self.history.get(&key) {
                    Some(h) if !reset => h.current,
                    _ => now,
                };
                self.history.insert(
                    key,
                    History {
                        previous,
                        current: now,
                    },
                );
                previous
            }
            PassKind::Motion => self.history.get(&key).map_or(now, |h| h.previous),
            PassKind::Shadow | PassKind::Normals => now,
        }
    }

    /// Selects and culls the nodes of every GPU terrain for this view and pushes them into
    /// `batcher` (key = terrain order index). `kind` decides the culling (none for the shadow
    /// map) and whether the view's motion history advances (the colour pass).
    pub(crate) fn collect(
        &mut self,
        ctx: &FeatureContext<'_>,
        batcher: &mut InstanceBatcher<TerrainInstance>,
        kind: PassKind,
        shadow_clip: Option<Mat4>,
    ) -> Result<FrameDraw> {
        if self.prepared.is_none() {
            Err(WorldRenderError::not_prepared(FEATURE))?;
        }
        let mut frame = FrameDraw {
            terrains: 0,
            nodes: 0,
            culled: 0,
            uploads: 0,
            notes: Vec::new(),
        };
        self.order.clear();
        let Some(world) = ctx.world else {
            frame
                .notes
                .push("the host supplied no extracted world".into());
            return Ok(frame);
        };
        let Some(set) = world.get_resource::<TerrainRenderSet>() else {
            frame.notes.push(
                "no TerrainRenderSet in the extracted world (call engine_world_render::install)"
                    .into(),
            );
            return Ok(frame);
        };
        // Drop GPU data and motion history of terrains no longer in the set.
        let live: Vec<&str> = set.items.iter().map(|i| i.id.as_str()).collect();
        self.terrains.retain(|id, _| live.contains(&id.as_str()));
        self.history
            .retain(|(_, id), _| live.contains(&id.as_str()));
        let planes = frustum_planes(shadow_clip.unwrap_or_else(|| ctx.view.clip_from_world()));
        for item in &set.items {
            self.collect_item(ctx, item, kind, &planes, batcher, &mut frame)?;
        }
        Ok(frame)
    }

    /// [`Shared::collect`] for one terrain of the render set.
    fn collect_item(
        &mut self,
        ctx: &FeatureContext<'_>,
        item: &TerrainRenderItem,
        kind: PassKind,
        planes: &[Vec4; 6],
        batcher: &mut InstanceBatcher<TerrainInstance>,
        frame: &mut FrameDraw,
    ) -> Result<()> {
        let world_from_local = Mat4::from_cols_array_2d(&item.world_from_local);
        let local_from_world = world_from_local.inverse();
        let viewer = local_from_world.transform_point3(ctx.view.camera_position());
        let gap = LodViewer::new(viewer, item.field.height_range()).gap;
        let now = ViewerState {
            viewer: [viewer.x, viewer.y, viewer.z, gap],
            world_from_local: item.world_from_local,
        };
        let key = (ctx.view.id, item.id.clone());
        let previous = self.advance_history(key, now, kind, ctx.view.reset_history);
        match self.sync_terrain(ctx.gpu, item, previous.world_from_local) {
            Ok(true) => frame.uploads += 1,
            Ok(false) => {}
            Err(error) => {
                frame.notes.push(error.to_string());
                return Ok(());
            }
        }
        let patch = self.patch(ctx.gpu, item.lod.node_resolution)?;
        let view = TerrainView {
            item,
            world_from_local,
            viewer,
            previous,
            order: self.order.len() as u64,
        };
        let drawn = push_nodes(
            &view,
            &self.terrains[&item.id],
            planes,
            &patch,
            batcher,
            frame,
        );
        self.order.push(item.id.clone());
        if drawn > 0 {
            frame.terrains += 1;
            frame.nodes += drawn;
        }
        Ok(())
    }

    /// Draws the batches `collect` produced; `group2` selects a shared shadow view.
    pub(crate) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view_group: &wgpu::BindGroup,
        batcher: &InstanceBatcher<TerrainInstance>,
        kind: PassKind,
        group2: Option<(&wgpu::BindGroup, &[u32])>,
    ) -> Result<DrawStats> {
        let prepared = self
            .prepared
            .as_ref()
            .ok_or(WorldRenderError::not_prepared(FEATURE))?;
        pass.set_pipeline(match kind {
            PassKind::Shadow => &prepared.shadow,
            PassKind::Normals => &prepared.normals,
            PassKind::Color => &prepared.color,
            PassKind::Motion => &prepared.motion,
        });
        pass.set_bind_group(0, view_group, &[]);
        if let Some((group, offsets)) = group2 {
            pass.set_bind_group(2, group, offsets);
        }
        let stats = batcher.draw(pass, Some(1), |pass, key| {
            if let Some(terrain) = self
                .order
                .get(key as usize)
                .and_then(|id| self.terrains.get(id))
            {
                pass.set_bind_group(1, &terrain.bind, &[]);
            }
        });
        Ok(stats)
    }

    /// Bind group and dynamic offset selecting one allocated shared shadow view.
    pub(crate) fn shadow_index(&self, index: u32) -> Result<(wgpu::BindGroup, u32)> {
        let prepared = self
            .prepared
            .as_ref()
            .ok_or(WorldRenderError::not_prepared(FEATURE))?;
        Ok((
            prepared.shadow_indices.clone(),
            index * prepared.shadow_index_stride,
        ))
    }

    pub(crate) fn set_shadowed(&mut self, view: ViewId, enabled: bool) {
        if enabled {
            self.shadowed.insert(view);
        } else {
            self.shadowed.remove(&view);
        }
    }

    pub(crate) fn take_shadowed(&mut self, view: ViewId) -> bool {
        self.shadowed.remove(&view)
    }

    /// Records that `view`'s colour pass drew terrain this frame.
    pub(crate) fn mark_colored(&mut self, view: ViewId) {
        self.colored.insert(view);
    }

    /// Whether `view`'s colour pass drew terrain this frame (consumed).
    pub(crate) fn take_colored(&mut self, view: ViewId) -> bool {
        self.colored.remove(&view)
    }
}
