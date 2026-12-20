//! GPU state of `world.foliage`: pipelines, per-type bind groups, uploaded meshes and textures,
//! and the per-view cell / frustum / distance / LOD selection that feeds the instance batcher.
mod pipelines;
mod upload;

use crate::WorldRenderError;
use bytemuck::{Pod, Zeroable};
use engine_core::Result;
use engine_foliage::{Cell, CellKey, Instance, LodLevel, LodTracker};
use engine_project::content::{Mesh, Texture};
use engine_project::world::foliage::{FoliageRenderItem, FoliageRenderSet};
use engine_render_pipeline::{
    DrawStats, FeatureContext, FeatureSetup, GpuMesh, GpuTexture, InstanceBatcher, ViewId,
    frustum_planes, sphere_in_frustum,
};
use glam::{Mat4, Vec3, Vec4};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const SHADER: &str = include_str!("foliage.wgsl");
const FEATURE: &str = "world.foliage";

/// Per-instance vertex data (`@location(4..=6)` of the foliage vertex shaders).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct FoliageInstance {
    /// Rotation quaternion `(x, y, z, w)`.
    pub rotation: [f32; 4],
    /// Position `xyz`, wind phase `w`.
    pub position_phase: [f32; 4],
    /// Scale `xyz`, 0.
    pub scale: [f32; 4],
}

impl FoliageInstance {
    fn of(instance: &Instance) -> Self {
        Self {
            rotation: instance.rotation,
            position_phase: [
                instance.position[0],
                instance.position[1],
                instance.position[2],
                instance.phase,
            ],
            scale: [instance.scale[0], instance.scale[1], instance.scale[2], 0.0],
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct TypeUniform {
    tint: [f32; 4],
    wind: [f32; 4],
    impostor: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct WindUniform {
    a: [f32; 4],
    b: [f32; 4],
}

struct Prepared {
    type_layout: wgpu::BindGroupLayout,
    wind_layout: wgpu::BindGroupLayout,
    mesh: wgpu::RenderPipeline,
    billboard: wgpu::RenderPipeline,
    shadow_mesh: wgpu::RenderPipeline,
    shadow_billboard: wgpu::RenderPipeline,
    shadow_indices: wgpu::BindGroup,
    shadow_index_stride: u32,
    _shadow_index_buffer: wgpu::Buffer,
    sampler: wgpu::Sampler,
    white: Arc<GpuTexture>,
    quad: Arc<GpuMesh>,
}

struct GpuType {
    meshes: Vec<Arc<GpuMesh>>,
    mesh_bind: wgpu::BindGroup,
    billboard_bind: Option<wgpu::BindGroup>,
    /// Conservative radius around the instance origin at scale 1 (meshes and impostor).
    radius: f32,
    _buffers: Vec<wgpu::Buffer>,
}

/// Facts about a cell, rebuilt when its revision changes.
struct CellFacts {
    revision: u64,
    y: [f32; 2],
    /// Largest `radius * scale` of its instances.
    reach: f32,
}

impl CellFacts {
    /// Facts that are stale for every cell revision.
    const STALE: Self = Self {
        revision: u64::MAX,
        y: [0.0; 2],
        reach: 0.0,
    };

    fn of(cell: &Cell, types: &[GpuType]) -> Self {
        let mut y = [f32::INFINITY, f32::NEG_INFINITY];
        let mut reach = 0.0f32;
        for i in &cell.instances {
            y = [y[0].min(i.position[1]), y[1].max(i.position[1])];
            let radius = types
                .get(usize::from(i.type_index))
                .map_or(0.0, |t| t.radius);
            reach = reach.max(radius * i.scale.iter().copied().fold(0.0, f32::max));
        }
        Self {
            revision: cell.revision,
            y,
            reach,
        }
    }
}

struct GpuSet {
    signature: Vec<usize>,
    types: Vec<GpuType>,
    wind_buffer: wgpu::Buffer,
    wind_bind: wgpu::BindGroup,
    cells: HashMap<CellKey, CellFacts>,
    trackers: HashMap<ViewId, LodTracker>,
}

/// One drawn batch (a type at one level).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BatchInfo {
    /// Id of the foliage set.
    pub set: String,
    /// Name of the foliage type.
    pub type_name: String,
    /// `Mesh(n)` or `Impostor`.
    pub level: LodLevel,
    /// Instances in the batch.
    pub instances: usize,
}

/// Counts of one collection pass.
#[derive(Default)]
pub(crate) struct FrameDraw {
    pub sets: usize,
    pub instances: usize,
    pub impostors: usize,
    pub cells_visited: usize,
    pub cells_culled: usize,
    pub culled_distance: usize,
    pub culled_frustum: usize,
    pub uploads: u64,
    pub batches: Vec<BatchInfo>,
    pub notes: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Shared {
    prepared: Option<Prepared>,
    sets: BTreeMap<String, GpuSet>,
    /// Keyed by the address of the source `Arc` (kept alive in the value).
    meshes: HashMap<usize, (Arc<Mesh>, Arc<GpuMesh>)>,
    textures: HashMap<usize, (Arc<Texture>, Arc<GpuTexture>)>,
    order: Vec<String>,
}

/// Batch key of a type of a set: set index, type index and the impostor bit.
fn batch_key(set_index: usize, t: usize, impostor: bool) -> u64 {
    ((set_index << 20) | (t << 1) | usize::from(impostor)) as u64
}

/// Instances drawn per (set index, type index, level code) of one colour collection.
type BatchCounts = BTreeMap<(usize, usize, u8), usize>;

/// The colour pass's selection for one view: cell and instance culling, LOD choice, batching.
struct Collector<'a> {
    planes: [Vec4; 6],
    camera: Vec3,
    quad: &'a Arc<GpuMesh>,
    batcher: &'a mut InstanceBatcher<FoliageInstance>,
    frame: FrameDraw,
    counts: BatchCounts,
}

impl Collector<'_> {
    /// Culls the cells of `item` and selects levels of their instances.
    fn set(&mut self, view: ViewId, item: &FoliageRenderItem, set: &mut GpuSet, set_index: usize) {
        set.cells.retain(|k, _| item.field.cell(*k).is_some());
        let tracker = set.trackers.entry(view).or_default();
        tracker.retain(|k| item.field.cell(k).is_some());
        let widest = item
            .types
            .iter()
            .map(|t| t.bands.cull_distance())
            .fold(0.0f32, f32::max);
        let camera = self.camera;
        for (key, cell) in item.field.cells() {
            self.frame.cells_visited += 1;
            let facts = set.cells.entry(key).or_insert(CellFacts::STALE);
            if facts.revision != cell.revision {
                *facts = CellFacts::of(cell, &set.types);
            }
            // Cell bounding sphere and distance test.
            let rect = item.field.cell_rect(key);
            let lo = Vec3::new(rect[0][0], facts.y[0] - facts.reach, rect[0][1]);
            let hi = Vec3::new(rect[1][0], facts.y[1] + facts.reach, rect[1][1]);
            let nearest = camera.clamp(lo, hi);
            if nearest.distance(camera) > widest {
                self.frame.cells_culled += 1;
                continue;
            }
            let centre = (lo + hi) * 0.5;
            if !sphere_in_frustum(&self.planes, centre, (hi - lo).length() * 0.5) {
                self.frame.cells_culled += 1;
                continue;
            }
            let levels = tracker.levels_mut(key, cell.revision, cell.instances.len());
            self.cell(item, &set.types, set_index, cell, levels);
        }
    }

    /// Selects the level of every instance of a visible cell and pushes the drawn ones.
    fn cell(
        &mut self,
        item: &FoliageRenderItem,
        types: &[GpuType],
        set_index: usize,
        cell: &Cell,
        levels: &mut [u8],
    ) {
        for (index, instance) in cell.instances.iter().enumerate() {
            let t = usize::from(instance.type_index);
            let (Some(render_type), Some(gpu_type)) = (item.types.get(t), types.get(t)) else {
                continue;
            };
            let position = Vec3::from(instance.position);
            let distance = position.distance(self.camera);
            let previous = LodLevel::from_code(levels[index]);
            let level = render_type.bands.select(distance, previous);
            levels[index] = level.to_code();
            if level == LodLevel::Culled {
                self.frame.culled_distance += 1;
                continue;
            }
            let scale = instance.scale.iter().copied().fold(0.0, f32::max);
            if !sphere_in_frustum(&self.planes, position, gpu_type.radius * scale) {
                self.frame.culled_frustum += 1;
                continue;
            }
            let data = FoliageInstance::of(instance);
            match level {
                LodLevel::Mesh(n) => {
                    let n = usize::from(n).min(gpu_type.meshes.len() - 1);
                    let key = batch_key(set_index, t, false);
                    self.batcher.push(&gpu_type.meshes[n], key, data);
                    *self.counts.entry((set_index, t, n as u8)).or_default() += 1;
                }
                LodLevel::Impostor => {
                    if gpu_type.billboard_bind.is_none() {
                        continue;
                    }
                    let key = batch_key(set_index, t, true);
                    self.batcher.push(self.quad, key, data);
                    *self.counts.entry((set_index, t, u8::MAX)).or_default() += 1;
                    self.frame.impostors += 1;
                }
                LodLevel::Culled => {}
            }
            self.frame.instances += 1;
        }
    }
}

/// The batches of one colour collection, named after their sets and types.
fn batch_infos(
    order: &[String],
    render_set: &FoliageRenderSet,
    counts: BatchCounts,
) -> Vec<BatchInfo> {
    let mut batches = Vec::new();
    for ((set_index, t, level), instances) in counts {
        let id = &order[set_index];
        let name = render_set
            .items
            .iter()
            .find(|i| &i.id == id)
            .and_then(|i| i.types.get(t))
            .map(|t| t.name.clone())
            .unwrap_or_default();
        batches.push(BatchInfo {
            set: id.clone(),
            type_name: name,
            level: if level == u8::MAX {
                LodLevel::Impostor
            } else {
                LodLevel::Mesh(level)
            },
            instances,
        });
    }
    batches
}

impl Shared {
    pub(crate) fn prepare(&mut self, setup: &FeatureSetup<'_>) -> Result<()> {
        self.prepared = Some(pipelines::prepared(setup)?);
        self.sets.clear();
        self.meshes.clear();
        self.textures.clear();
        self.order.clear();
        Ok(())
    }

    fn quad(&self) -> Result<Arc<GpuMesh>, WorldRenderError> {
        self.prepared
            .as_ref()
            .map(|p| p.quad.clone())
            .ok_or(WorldRenderError::not_prepared(FEATURE))
    }

    /// Syncs `item`'s GPU data and appends it to the draw order; `None` (with a note in
    /// `frame`) when the sync failed.
    fn begin_set(
        &mut self,
        ctx: &FeatureContext<'_>,
        item: &FoliageRenderItem,
        frame: &mut FrameDraw,
    ) -> Option<usize> {
        match self.sync_set(ctx.gpu, item) {
            Ok(true) => frame.uploads += 1,
            Ok(false) => {}
            Err(error) => {
                frame.notes.push(format!("{}: {error}", item.id));
                return None;
            }
        }
        let set_index = self.order.len();
        self.order.push(item.id.clone());
        Some(set_index)
    }

    /// Culls and selects levels for every GPU foliage set in this view and pushes the surviving
    /// instances into `batcher` (key = set index, type index and the impostor bit).
    pub(crate) fn collect(
        &mut self,
        ctx: &FeatureContext<'_>,
        batcher: &mut InstanceBatcher<FoliageInstance>,
    ) -> Result<FrameDraw> {
        let quad = self.quad()?;
        let mut frame = FrameDraw::default();
        self.order.clear();
        let Some(world) = ctx.world else {
            frame
                .notes
                .push("the host supplied no extracted world".into());
            return Ok(frame);
        };
        let Some(render_set) = world.get_resource::<FoliageRenderSet>() else {
            frame.notes.push(
                "no FoliageRenderSet in the extracted world (call engine_world_render::install)"
                    .into(),
            );
            return Ok(frame);
        };
        let live: Vec<&str> = render_set.items.iter().map(|i| i.id.as_str()).collect();
        self.sets.retain(|id, _| live.contains(&id.as_str()));
        let mut collector = Collector {
            planes: frustum_planes(ctx.view.clip_from_world()),
            camera: ctx.view.camera_position(),
            quad: &quad,
            batcher,
            frame,
            counts: BatchCounts::new(),
        };
        for item in &render_set.items {
            let Some(set_index) = self.begin_set(ctx, item, &mut collector.frame) else {
                continue;
            };
            let Some(set) = self.sets.get_mut(&item.id) else {
                continue;
            };
            collector.frame.sets += 1;
            collector.set(ctx.view.id, item, set, set_index);
        }
        let mut frame = collector.frame;
        frame.batches = batch_infos(&self.order, render_set, collector.counts);
        Ok(frame)
    }

    /// Select casters against this light's tile, independently of colour frustum culling.
    /// Beyond the camera's visible distance, use the coarsest real mesh instead of
    /// suppressing a caster that can still project into the tile.
    pub(crate) fn collect_shadow(
        &mut self,
        ctx: &FeatureContext<'_>,
        batcher: &mut InstanceBatcher<FoliageInstance>,
        clip: Mat4,
    ) -> Result<FrameDraw> {
        let quad = self.quad()?;
        let mut frame = FrameDraw::default();
        self.order.clear();
        let Some(render_set) = ctx.world.and_then(|w| w.get_resource::<FoliageRenderSet>()) else {
            return Ok(frame);
        };
        let live: Vec<&str> = render_set.items.iter().map(|i| i.id.as_str()).collect();
        self.sets.retain(|id, _| live.contains(&id.as_str()));
        let planes = frustum_planes(clip);
        let camera = ctx.view.camera_position();
        for item in &render_set.items {
            let Some(set_index) = self.begin_set(ctx, item, &mut frame) else {
                continue;
            };
            let Some(set) = self.sets.get(&item.id) else {
                continue;
            };
            // Preview the same hysteretic choice the later colour pass will make,
            // without advancing its per-view tracker during any shadow tile.
            let mut tracker = set.trackers.get(&ctx.view.id).cloned().unwrap_or_default();
            for (key, cell) in item.field.cells() {
                let levels = tracker.levels_mut(key, cell.revision, cell.instances.len());
                for (index, instance) in cell.instances.iter().enumerate() {
                    let t = usize::from(instance.type_index);
                    let (Some(render_type), Some(gpu_type)) = (item.types.get(t), set.types.get(t))
                    else {
                        continue;
                    };
                    let position = Vec3::from(instance.position);
                    let scale = instance.scale.iter().copied().fold(0.0, f32::max);
                    // Wind displaces vertices horizontally; bound the maximum gust/side sway.
                    let wind_reach = item.wind.strength.abs()
                        * (1.0 + item.wind.gust_strength.abs())
                        * render_type.wind_weight.abs()
                        * 1.5;
                    if !sphere_in_frustum(&planes, position, gpu_type.radius * scale + wind_reach) {
                        continue;
                    }
                    let distance = position.distance(camera);
                    let previous = LodLevel::from_code(levels[index]);
                    let level = match render_type.bands.select(distance, previous) {
                        LodLevel::Culled => LodLevel::Mesh((gpu_type.meshes.len() - 1) as u8),
                        level => level,
                    };
                    let data = FoliageInstance::of(instance);
                    match level {
                        LodLevel::Mesh(n) => batcher.push(
                            &gpu_type.meshes[usize::from(n).min(gpu_type.meshes.len() - 1)],
                            batch_key(set_index, t, false),
                            data,
                        ),
                        LodLevel::Impostor if gpu_type.billboard_bind.is_some() => {
                            batcher.push(&quad, batch_key(set_index, t, true), data)
                        }
                        _ => continue,
                    }
                    frame.instances += 1;
                }
            }
        }
        Ok(frame)
    }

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

    /// Draws the batches `collect` produced.
    pub(crate) fn draw(
        &self,
        pass: &mut wgpu::RenderPass<'_>,
        view_group: &wgpu::BindGroup,
        batcher: &InstanceBatcher<FoliageInstance>,
        shadow: bool,
    ) -> Result<DrawStats> {
        let prepared = self
            .prepared
            .as_ref()
            .ok_or(WorldRenderError::not_prepared(FEATURE))?;
        pass.set_bind_group(0, view_group, &[]);
        let stats = batcher.draw(pass, Some(1), |pass, key| {
            let set_index = (key >> 20) as usize;
            let t = ((key >> 1) & 0x7_FFFF) as usize;
            let billboard = key & 1 == 1;
            let Some(set) = self.order.get(set_index).and_then(|id| self.sets.get(id)) else {
                return;
            };
            let Some(gpu_type) = set.types.get(t) else {
                return;
            };
            let bind = if billboard {
                gpu_type.billboard_bind.as_ref()
            } else {
                Some(&gpu_type.mesh_bind)
            };
            let Some(bind) = bind else { return };
            pass.set_pipeline(match (shadow, billboard) {
                (true, true) => &prepared.shadow_billboard,
                (true, false) => &prepared.shadow_mesh,
                (false, true) => &prepared.billboard,
                (false, false) => &prepared.mesh,
            });
            pass.set_bind_group(1, bind, &[]);
            pass.set_bind_group(2, &set.wind_bind, &[]);
        });
        Ok(stats)
    }
}
