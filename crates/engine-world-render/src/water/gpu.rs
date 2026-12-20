//! GPU state of the water features: pipelines, per-body uniforms, meshes and textures, and the
//! per-view copies of scene colour and depth.
mod pipelines;
mod upload;

use crate::WorldRenderError;
use bytemuck::{Pod, Zeroable};
use engine_core::Result;
use engine_project::world::water::{WaterRenderItem, WaterRenderSet};
use engine_render_pipeline::{
    DEPTH_FORMAT, DrawStats, FeatureContext, FeatureSetup, GpuContext, GpuMesh, HDR_FORMAT,
};
use engine_water::{NoGround, Underwater, WaterSurface};
use glam::{Mat4, Vec3};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

const WATER_SHADER: &str = include_str!("water.wgsl");
const UNDERWATER_SHADER: &str = include_str!("underwater.wgsl");
/// Gerstner waves the shader evaluates (the model's maximum).
pub const GPU_WAVES: usize = engine_water::MAX_GERSTNER_WAVES;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct WaterUniform {
    world_from_local: [[f32; 4]; 4],
    params: [f32; 4],
    params2: [f32; 4],
    shallow: [f32; 4],
    deep: [f32; 4],
    absorption: [f32; 4],
    foam: [f32; 4],
    fog: [f32; 4],
    shore: [f32; 4],
    waves_a: [[f32; 4]; GPU_WAVES],
    waves_b: [[f32; 4]; GPU_WAVES],
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct FogUniform {
    color_density: [f32; 4],
    absorption: [f32; 4],
}

struct Prepared {
    layout: wgpu::BindGroupLayout,
    fog_layout: wgpu::BindGroupLayout,
    water: wgpu::RenderPipeline,
    shadow: wgpu::RenderPipeline,
    shadow_indices: wgpu::BindGroup,
    shadow_index_stride: u32,
    _shadow_index_buffer: wgpu::Buffer,
    underwater: wgpu::RenderPipeline,
    sampler: wgpu::Sampler,
    /// 1 x 1 placeholders for bodies without an ocean frame or shore grid.
    blank_rgba: wgpu::Texture,
    blank_rg: wgpu::Texture,
    blank_color: wgpu::Texture,
    blank_depth: wgpu::Texture,
    fog_uniform: wgpu::Buffer,
}

/// Per-view copies of the HDR colour and depth (render size).
struct SceneCopies {
    size: [u32; 2],
    color: wgpu::Texture,
    depth: wgpu::Texture,
}

struct GpuBody {
    revision: u64,
    uniform: wgpu::Buffer,
    mesh: Arc<GpuMesh>,
    /// Grid side, displacement and normal textures, and the time bits of the uploaded frame.
    ocean: Option<(usize, wgpu::Texture, wgpu::Texture, usize)>,
    /// Shore texture and the FNV-1a hash of the uploaded grid.
    shore: Option<(wgpu::Texture, usize)>,
}

/// Counts of one water pass.
#[derive(Default)]
pub(crate) struct FrameDraw {
    pub bodies: usize,
    pub uploads: u64,
    pub notes: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Shared {
    prepared: Option<Prepared>,
    bodies: BTreeMap<String, GpuBody>,
    grids: HashMap<u32, Arc<GpuMesh>>,
    copies: Option<SceneCopies>,
}

/// The scene colour and depth a body bind group samples (copies, or placeholders for the
/// shadow pass).
struct SceneViews<'a> {
    color: &'a wgpu::TextureView,
    depth: &'a wgpu::TextureView,
}

/// The bind group of one body: its uniform, ocean and shore textures (placeholders where it
/// has none), the scene views and the sampler.
fn body_bind_group(
    gpu: &GpuContext,
    prepared: &Prepared,
    body: &GpuBody,
    scene: &SceneViews<'_>,
    label: &str,
) -> wgpu::BindGroup {
    let blank = prepared.blank_rgba.create_view(&Default::default());
    let blank_rg = prepared.blank_rg.create_view(&Default::default());
    let (displacement, normal) = match &body.ocean {
        Some((_, d, n, _)) => (
            d.create_view(&Default::default()),
            n.create_view(&Default::default()),
        ),
        None => (blank.clone(), blank),
    };
    let shore = body
        .shore
        .as_ref()
        .map_or(blank_rg, |(t, _)| t.create_view(&Default::default()));
    let views = [&displacement, &normal, &shore, scene.color, scene.depth];
    let mut entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: body.uniform.as_entire_binding(),
    }];
    for (binding, view) in (1..).zip(views) {
        entries.push(wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        });
    }
    entries.push(wgpu::BindGroupEntry {
        binding: 6,
        resource: wgpu::BindingResource::Sampler(&prepared.sampler),
    });
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout: &prepared.layout,
        entries: &entries,
    })
}

/// Records one draw of `mesh` with `group` as bind group 1.
fn draw_body(pass: &mut wgpu::RenderPass<'_>, group: &wgpu::BindGroup, mesh: &GpuMesh) {
    pass.set_bind_group(1, group, &[]);
    pass.set_vertex_buffer(0, mesh.vertex.slice(..));
    match &mesh.index {
        Some(index) => {
            pass.set_index_buffer(index.slice(..), wgpu::IndexFormat::Uint32);
            pass.draw_indexed(0..mesh.count, 0, 0..1);
        }
        None => pass.draw(0..mesh.count, 0..1),
    }
}

/// The underwater state of a camera at world `camera`: the body whose surface is above it
/// (the highest surface when several are), from the surfaces' CPU queries.
#[must_use]
pub fn camera_underwater(
    set: &WaterRenderSet,
    camera: Vec3,
) -> Option<(String, Underwater, Arc<WaterSurface>)> {
    let mut best: Option<(f32, String, Underwater, Arc<WaterSurface>)> = None;
    for item in &set.items {
        let m = Mat4::from_cols_array_2d(&item.world_from_local);
        let local = m.inverse().transform_point3(camera);
        if let Some(under) = item.surface.underwater(local, &NoGround)
            && best.as_ref().is_none_or(|b| under.depth > b.0)
        {
            best = Some((under.depth, item.id.clone(), under, item.surface.clone()));
        }
    }
    best.map(|(_, id, under, surface)| (id, under, surface))
}

impl Shared {
    pub(crate) fn is_prepared(&self) -> bool {
        self.prepared.is_some()
    }

    pub(crate) fn prepare(&mut self, setup: &FeatureSetup<'_>) -> Result<()> {
        self.prepared = Some(pipelines::prepared(setup)?);
        self.bodies.clear();
        self.grids.clear();
        self.copies = None;
        Ok(())
    }

    fn prepared(&self, feature: &'static str) -> Result<&Prepared, WorldRenderError> {
        self.prepared
            .as_ref()
            .ok_or(WorldRenderError::not_prepared(feature))
    }

    /// Syncs every body of `items` (dropping bodies no longer in `set`); returns the ids of
    /// the bodies that synced and notes the others in `frame`.
    fn sync_bodies<'a>(
        &mut self,
        gpu: &GpuContext,
        set: &WaterRenderSet,
        items: impl Iterator<Item = &'a WaterRenderItem>,
        frame: &mut FrameDraw,
    ) -> Vec<String> {
        let live: Vec<&str> = set.items.iter().map(|i| i.id.as_str()).collect();
        self.bodies.retain(|id, _| live.contains(&id.as_str()));
        let mut drawn = Vec::new();
        for item in items {
            match self.sync_body(gpu, item) {
                Ok(n) => {
                    frame.uploads += n;
                    drawn.push(item.id.clone());
                }
                Err(error) => frame.notes.push(format!("{}: {error}", item.id)),
            }
        }
        drawn
    }

    /// Copies the current HDR colour and depth into the per-view copies (resized on demand);
    /// returns views of the colour and depth copies.
    fn copy_scene(
        &mut self,
        ctx: &mut FeatureContext<'_>,
    ) -> Result<(wgpu::TextureView, wgpu::TextureView)> {
        let size = ctx.render_size();
        let copies = match &mut self.copies {
            Some(copies) if copies.size == size => copies,
            slot => {
                let make = |label: &str, format: wgpu::TextureFormat| {
                    ctx.gpu.device.create_texture(&wgpu::TextureDescriptor {
                        label: Some(label),
                        size: wgpu::Extent3d {
                            width: size[0],
                            height: size[1],
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                        view_formats: &[],
                    })
                };
                slot.insert(SceneCopies {
                    size,
                    color: make("world.water scene colour", HDR_FORMAT),
                    depth: make("world.water scene depth", DEPTH_FORMAT),
                })
            }
        };
        let hdr = ctx.scene_color()?.texture.clone();
        let depth = ctx.depth()?.texture.clone();
        let extent = wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        };
        for (from, to) in [(&hdr, &copies.color), (&depth, &copies.depth)] {
            ctx.encoder.copy_texture_to_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: from,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyTextureInfo {
                    texture: to,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                extent,
            );
        }
        Ok((
            copies.color.create_view(&Default::default()),
            copies.depth.create_view(&Default::default()),
        ))
    }

    /// Draws every body of the render set into the view (`world.water`).
    pub(crate) fn draw_water(&mut self, ctx: &mut FeatureContext<'_>) -> Result<FrameDraw> {
        self.prepared(crate::names::WATER)?;
        let mut frame = FrameDraw::default();
        let Some(world) = ctx.world else {
            frame
                .notes
                .push("the host supplied no extracted world".into());
            return Ok(frame);
        };
        let Some(set) = world.get_resource::<WaterRenderSet>() else {
            frame.notes.push(
                "no WaterRenderSet in the extracted world (call engine_world_render::install)"
                    .into(),
            );
            return Ok(frame);
        };
        let drawn = self.sync_bodies(ctx.gpu, set, set.items.iter(), &mut frame);
        if drawn.is_empty() {
            return Ok(frame);
        }
        let (color_view, depth_view) = self.copy_scene(ctx)?;
        let prepared = self.prepared(crate::names::WATER)?;
        let scene = SceneViews {
            color: &color_view,
            depth: &depth_view,
        };
        let groups: Vec<_> = drawn
            .iter()
            .map(|id| {
                let body = &self.bodies[id];
                let group = body_bind_group(ctx.gpu, prepared, body, &scene, "world.water");
                (group, body.mesh.clone())
            })
            .collect();
        let view_group = ctx.view_bind_group;
        let mut pass = ctx.scene_pass("world.water")?;
        pass.set_pipeline(&prepared.water);
        pass.set_bind_group(0, view_group, &[]);
        for (group, mesh) in &groups {
            draw_body(&mut pass, group, mesh);
        }
        drop(pass);
        frame.bodies = groups.len();
        Ok(frame)
    }

    /// Opted-in water draws opaque depth from the same displaced mesh and uniforms as colour.
    pub(crate) fn draw_shadow(
        &mut self,
        ctx: &mut FeatureContext<'_>,
    ) -> Result<(FrameDraw, DrawStats)> {
        self.prepared(crate::names::WATER)?;
        let mut frame = FrameDraw::default();
        let views = ctx.shadow_views()?.to_vec();
        if views.is_empty() {
            return Ok((frame, Default::default()));
        }
        let Some(set) = ctx.world.and_then(|w| w.get_resource::<WaterRenderSet>()) else {
            return Ok((frame, Default::default()));
        };
        let casters = set.items.iter().filter(|i| i.cast_shadows);
        let drawn = self.sync_bodies(ctx.gpu, set, casters, &mut frame);
        if drawn.is_empty() {
            return Ok((frame, Default::default()));
        }
        let prepared = self.prepared(crate::names::WATER)?;
        let blank_color = prepared.blank_color.create_view(&Default::default());
        let blank_depth = prepared.blank_depth.create_view(&Default::default());
        let scene = SceneViews {
            color: &blank_color,
            depth: &blank_depth,
        };
        let groups: Vec<_> = drawn
            .iter()
            .map(|id| {
                let body = &self.bodies[id];
                let group = body_bind_group(ctx.gpu, prepared, body, &scene, "world.water.shadow");
                (group, body.mesh.clone())
            })
            .collect();
        let mut stats = DrawStats::default();
        let view_group = ctx.view_bind_group;
        for (tile, view) in views.iter().enumerate() {
            let mut pass = ctx.shadow_pass("world.water.shadow", tile)?;
            pass.set_pipeline(&prepared.shadow);
            pass.set_bind_group(0, view_group, &[]);
            pass.set_bind_group(
                2,
                &prepared.shadow_indices,
                &[view.index * prepared.shadow_index_stride],
            );
            for (bind, mesh) in &groups {
                draw_body(&mut pass, bind, mesh);
                stats.draw_calls += 1;
                stats.instances += 1;
            }
        }
        frame.bodies = groups.len();
        Ok((frame, stats))
    }

    /// Fogs the view when its camera is under a water surface (`world.water.underwater`);
    /// returns the body id when it did.
    pub(crate) fn draw_underwater(
        &mut self,
        ctx: &mut FeatureContext<'_>,
    ) -> Result<Option<String>> {
        self.prepared(crate::names::WATER_UNDERWATER)?;
        let Some(set) = ctx.world.and_then(|w| w.get_resource::<WaterRenderSet>()) else {
            return Ok(None);
        };
        let Some((id, _, surface)) = camera_underwater(set, ctx.view.camera_position()) else {
            return Ok(None);
        };
        let (color_view, depth_view) = self.copy_scene(ctx)?;
        let prepared = self.prepared(crate::names::WATER_UNDERWATER)?;
        let optics = &surface.optics;
        let fog = FogUniform {
            color_density: [
                optics.fog_color[0],
                optics.fog_color[1],
                optics.fog_color[2],
                optics.fog_density,
            ],
            absorption: [
                optics.absorption[0],
                optics.absorption[1],
                optics.absorption[2],
                0.0,
            ],
        };
        ctx.gpu
            .queue
            .write_buffer(&prepared.fog_uniform, 0, bytemuck::bytes_of(&fog));
        let group = ctx
            .gpu
            .device
            .create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("world.water.underwater"),
                layout: &prepared.fog_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: prepared.fog_uniform.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&color_view),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::TextureView(&depth_view),
                    },
                ],
            });
        let hdr = ctx.scene_color()?.view.clone();
        let view_group = ctx.view_bind_group;
        let mut pass = ctx.encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("world.water.underwater"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &hdr,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&prepared.underwater);
        pass.set_bind_group(0, view_group, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.draw(0..3, 0..1);
        drop(pass);
        Ok(Some(id))
    }
}
