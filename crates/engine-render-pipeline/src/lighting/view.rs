//! Lighting state of one view.

use super::fog::ViewFog;
use super::groups::{Maps, Parts, compute_groups, view_group};
use super::renderer::LightingRenderer;
use super::resources::{
    Atlas, GrowBuffer, READBACK_FAILED, READBACK_IDLE, READBACK_PENDING, READBACK_READY, Readback,
};
use super::sky::{CloudShadowLookup, SkyInputs, ViewSky};
use super::{
    CLUSTER_COUNT, CLUSTER_DIMS, CLUSTER_HEADER_BYTES, ClusterStats, LightingFrame, LightingReport,
    MAX_LIGHTS_PER_CLUSTER, READBACK_BYTES, plan_lights,
};
use crate::context::PipelineLayouts;
use crate::error::Result;
use crate::fog::FogInputs;
use crate::lights::{GpuLight, GpuShadow};
use crate::shadows::ShadowRenderView;
use bytemuck::Zeroable;
use engine_render_wgpu::GpuContext;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

/// Lighting state of one view.
pub(crate) struct ViewLighting {
    lights: GrowBuffer,
    shadows: GrowBuffer,
    grid: wgpu::Buffer,
    lists: wgpu::Buffer,
    pub(super) stats: wgpu::Buffer,
    pub(super) readback: Readback,
    pub(super) timestamps: Option<(wgpu::QuerySet, wgpu::Buffer)>,
    atlas: Atlas,
    no_atlas: Atlas,
    bind_group: wgpu::BindGroup,
    shadow_group: wgpu::BindGroup,
    pub(super) compute_view: wgpu::BindGroup,
    pub(super) compute_lists: wgpu::BindGroup,
    uniform: wgpu::Buffer,
    /// Views bound at `engine::view` 7..=10 and the texture they belong to
    /// (`None` for the placeholders).
    screen: [wgpu::TextureView; 4],
    screen_texture: Option<wgpu::Texture>,
    /// Bound at `engine::view` 11..=14.
    sky: ViewSky,
    /// Bound at `engine::view` 15 (`None` for the placeholder).
    decals: Option<wgpu::TextureView>,
    /// Bound at `engine::view` 16..=17.
    fog: ViewFog,
    /// Unit direction toward the first directional light of this frame.
    pub sun: Option<[f32; 3]>,
    /// Shadow views of this frame.
    pub draws: Vec<ShadowRenderView>,
    /// Whether the cluster pass runs this frame.
    pub dispatch: bool,
    stats_seen: Option<ClusterStats>,
    pub report: LightingReport,
}

impl ViewLighting {
    pub fn new(
        gpu: &GpuContext,
        layouts: &PipelineLayouts,
        renderer: &LightingRenderer,
        uniform: &wgpu::Buffer,
    ) -> Self {
        let device = &gpu.device;
        let lights = GrowBuffer::new(device, "engine lights", 256);
        let shadows = GrowBuffer::new(device, "engine shadows", 256);
        let buffer = |label, size, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size,
                usage,
                mapped_at_creation: false,
            })
        };
        let storage = wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST;
        let grid = buffer(
            "engine cluster grid",
            CLUSTER_HEADER_BYTES + 4 * u64::from(CLUSTER_COUNT),
            storage,
        );
        let lists = buffer(
            "engine cluster lights",
            4 * u64::from(CLUSTER_COUNT * MAX_LIGHTS_PER_CLUSTER),
            storage,
        );
        let stats = buffer(
            "engine cluster stats",
            16,
            storage | wgpu::BufferUsages::COPY_SRC,
        );
        let readback = Readback {
            buffer: buffer(
                "engine cluster readback",
                READBACK_BYTES,
                wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            ),
            state: Arc::new(AtomicU8::new(READBACK_IDLE)),
            encoded: false,
            timed: false,
            pending_timed: false,
        };
        let timestamps = renderer.timestamps.then(|| cluster_timestamps(device));
        gpu.queue.write_buffer(&grid, 0, &default_cluster_header());
        gpu.queue.write_buffer(&lights.buffer, 0, &[0; 16]);
        let atlas = Atlas::new(device, 64, 1);
        let no_atlas = Atlas::new(device, 1, 1);
        let sky = ViewSky::new(device);
        let fog = ViewFog::new(device);
        let parts = Parts {
            uniform,
            lights: &lights.buffer,
            shadows: &shadows.buffer,
            grid: &grid,
            lists: &lists,
            sampler: &renderer.sampler,
            screen: &renderer.screen_defaults,
            sky_uniform: &sky.uniform,
            sky_sampler: &renderer.sky_sampler,
            fog_uniform: &fog.uniform,
            fog_light: &renderer.sky_default,
            decals: &renderer.decal_default,
        };
        let group = |atlas| {
            let maps = Maps {
                atlas,
                sky: &renderer.sky_default,
                cloud_shadows: &renderer.cloud_shadow_default,
            };
            view_group(device, layouts, &parts, &maps)
        };
        let (bind_group, shadow_group) = (group(&atlas), group(&no_atlas));
        let (compute_view, compute_lists) = compute_groups(device, renderer, &parts, &stats);
        Self {
            lights,
            shadows,
            grid,
            lists,
            stats,
            readback,
            timestamps,
            atlas,
            no_atlas,
            bind_group,
            shadow_group,
            compute_view,
            compute_lists,
            uniform: uniform.clone(),
            screen: renderer.screen_defaults.clone(),
            screen_texture: None,
            sky,
            decals: None,
            fog,
            sun: None,
            draws: Vec::new(),
            dispatch: false,
            stats_seen: None,
            report: LightingReport::default(),
        }
    }

    /// `engine::view` group with the shadow atlas, the sky volume and the clouds'
    /// shadow map.
    pub fn bind_group(&self) -> &wgpu::BindGroup {
        &self.bind_group
    }

    /// Bind `screen` (or the placeholders) at `engine::view` 7..=10,
    /// rebuilding the view groups when the textures changed.
    pub fn set_screen(
        &mut self,
        device: &wgpu::Device,
        layouts: &PipelineLayouts,
        renderer: &LightingRenderer,
        screen: Option<&crate::targets::ScreenLighting>,
    ) {
        let texture = screen.map(|s| s.shadow.texture.clone());
        if texture == self.screen_texture {
            return;
        }
        self.screen = match screen {
            Some(s) => s.targets().map(|t| t.view.clone()),
            None => renderer.screen_defaults.clone(),
        };
        self.screen_texture = texture;
        self.rebind(device, layouts, renderer);
    }

    /// Bind the decal material of this frame (or the placeholder) at
    /// `engine::view` 15, rebuilding the view groups when it changed. The decal
    /// pass that writes it must not bind a view group.
    pub fn set_decals(
        &mut self,
        device: &wgpu::Device,
        layouts: &PipelineLayouts,
        renderer: &LightingRenderer,
        material: Option<&wgpu::TextureView>,
    ) {
        if self.decals.as_ref() == material {
            return;
        }
        self.decals = material.cloned();
        self.rebind(device, layouts, renderer);
    }

    /// Start a frame without sky light, aerial perspective and cloud shadows;
    /// `used` are the ones whose features run, which allocates their textures.
    pub fn set_sky(
        &mut self,
        gpu: &GpuContext,
        layouts: &PipelineLayouts,
        renderer: &LightingRenderer,
        used: SkyInputs,
    ) {
        if self.sky.begin_frame(&gpu.device, &gpu.queue, used) {
            self.rebind(&gpu.device, layouts, renderer);
        }
    }

    /// The volume an atmosphere feature of this frame fills. Bind
    /// [`Self::shadow_group`] while writing it: [`Self::bind_group`] samples it.
    pub fn sky_volume(&self) -> Option<&wgpu::TextureView> {
        self.sky.volume.as_ref()
    }

    /// Light this frame's surfaces with the maps in the sky volume.
    pub fn enable_sky(&self, queue: &wgpu::Queue) {
        self.sky.enable_environment(queue);
    }

    /// Offer the aerial perspective in the sky volume, which covers `reach`
    /// metres after `scale`, to this frame's blended surfaces. `planet` is its
    /// radius and the camera's altitude, in metres: the scaled distance ends there.
    pub fn enable_aerial(&self, queue: &wgpu::Queue, [scale, reach]: [f32; 2], planet: [f32; 2]) {
        self.sky.enable_aerial(queue, [scale, reach], planet);
    }

    /// The shadow map the cloud shadow feature of this frame fills. Bind
    /// [`Self::shadow_group`] while writing it, as for [`Self::sky_volume`].
    pub fn cloud_shadow_map(&self) -> Option<&wgpu::TextureView> {
        self.sky.cloud_shadows.as_ref()
    }

    /// Shadow the sun of this frame with the filled map of the clouds.
    pub fn enable_cloud_shadows(&self, queue: &wgpu::Queue, lookup: &CloudShadowLookup) {
        self.sky.enable_cloud_shadows(queue, lookup);
    }

    /// Start a frame without fog, with the froxel grid of the last one unbound.
    pub fn begin_fog(
        &mut self,
        gpu: &GpuContext,
        layouts: &PipelineLayouts,
        renderer: &LightingRenderer,
    ) {
        if self.fog.begin_frame(&gpu.queue) {
            self.rebind(&gpu.device, layouts, renderer);
        }
    }

    /// Give the fog of this frame to `engine::fog`. Passes encoded from now on also
    /// see its froxel grid.
    pub fn publish_fog(
        &mut self,
        gpu: &GpuContext,
        layouts: &PipelineLayouts,
        renderer: &LightingRenderer,
        inputs: FogInputs,
    ) {
        if self.fog.publish(&gpu.queue, inputs) {
            self.rebind(&gpu.device, layouts, renderer);
        }
    }

    fn parts<'a>(&'a self, renderer: &'a LightingRenderer) -> Parts<'a> {
        Parts {
            uniform: &self.uniform,
            lights: &self.lights.buffer,
            shadows: &self.shadows.buffer,
            grid: &self.grid,
            lists: &self.lists,
            sampler: &renderer.sampler,
            screen: &self.screen,
            sky_uniform: &self.sky.uniform,
            sky_sampler: &renderer.sky_sampler,
            fog_uniform: &self.fog.uniform,
            fog_light: self.fog.light.as_ref().unwrap_or(&renderer.sky_default),
            decals: self.decals.as_ref().unwrap_or(&renderer.decal_default),
        }
    }

    /// Rebuild both `engine::view` groups after one of their resources changed.
    fn rebind(
        &mut self,
        device: &wgpu::Device,
        layouts: &PipelineLayouts,
        renderer: &LightingRenderer,
    ) {
        let parts = self.parts(renderer);
        let none = Maps {
            atlas: &self.no_atlas,
            sky: &renderer.sky_default,
            cloud_shadows: &renderer.cloud_shadow_default,
        };
        let maps = Maps {
            atlas: &self.atlas,
            sky: self.sky.volume.as_ref().unwrap_or(none.sky),
            cloud_shadows: self
                .sky
                .cloud_shadows
                .as_ref()
                .unwrap_or(none.cloud_shadows),
        };
        let bind_group = view_group(device, layouts, &parts, &maps);
        let shadow_group = view_group(device, layouts, &parts, &none);
        self.bind_group = bind_group;
        self.shadow_group = shadow_group;
    }

    /// `engine::view` group with a placeholder atlas (Shadow stage) and without
    /// the sky volume and the clouds' shadow map.
    pub fn shadow_group(&self) -> &wgpu::BindGroup {
        &self.shadow_group
    }

    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    /// Plan and upload this frame's lights; returns the uploaded light count.
    pub fn prepare(
        &mut self,
        gpu: &GpuContext,
        layouts: &PipelineLayouts,
        renderer: &LightingRenderer,
        frame: &LightingFrame<'_>,
    ) -> Result<u32> {
        // A copy encoded by a frame that failed before submission never ran.
        self.readback.encoded = false;
        self.collect_readback(gpu);
        let plan = plan_lights(frame)?;
        let device = &gpu.device;
        let queue = &gpu.queue;
        let mut light_bytes = Vec::with_capacity(16 + 80 * plan.lights.len().max(1));
        light_bytes.extend_from_slice(bytemuck::cast_slice(&[
            plan.lights.len() as u32,
            plan.directional,
            0,
            0,
        ]));
        if plan.lights.is_empty() {
            light_bytes.extend_from_slice(bytemuck::bytes_of(&GpuLight::zeroed()));
        } else {
            light_bytes.extend_from_slice(bytemuck::cast_slice(&plan.lights));
        }
        let shadow_bytes: Vec<u8> = if plan.shadows.is_empty() {
            bytemuck::bytes_of(&GpuShadow::zeroed()).to_vec()
        } else {
            bytemuck::cast_slice(&plan.shadows).to_vec()
        };
        let mut rebind = self
            .lights
            .write(device, queue, "engine lights", &light_bytes);
        rebind |= self
            .shadows
            .write(device, queue, "engine shadows", &shadow_bytes);
        queue.write_buffer(&self.grid, 0, &plan.header);
        if plan.pages > 0
            && (self.atlas.page_size != frame.atlas.page_size || self.atlas.layers < plan.pages)
        {
            let layers = if self.atlas.page_size == frame.atlas.page_size {
                plan.pages.max(self.atlas.layers)
            } else {
                plan.pages
            };
            self.atlas = Atlas::new(device, frame.atlas.page_size, layers);
            rebind = true;
        }
        if rebind {
            self.rebind(device, layouts, renderer);
            let groups = compute_groups(device, renderer, &self.parts(renderer), &self.stats);
            (self.compute_view, self.compute_lists) = groups;
        }
        self.dispatch = frame.clusters;
        if self.dispatch {
            queue.write_buffer(&self.stats, 0, &[0; 16]);
        }
        self.sun = plan
            .lights
            .first()
            .filter(|_| plan.directional > 0)
            .map(|light| light.direction);
        self.draws = plan.draws;
        self.report = plan.report;
        self.report.cluster_stats = self.stats_seen;
        Ok(plan.lights.len() as u32)
    }

    /// Clear once before any Shadow-stage writer, regardless of feature order.
    pub fn clear_shadows(&self, encoder: &mut wgpu::CommandEncoder) {
        for (layer, target) in self.atlas.layer_views.iter().enumerate() {
            if !self.draws.iter().any(|draw| draw.layer == layer as u32) {
                continue;
            }
            let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("engine clear shadow atlas layer"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: target,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(1.0),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                ..Default::default()
            });
        }
    }

    /// Start mapping the cluster readback encoded this frame (call after the
    /// submission that contains the cluster pass).
    pub fn after_submit(&mut self) {
        if !self.readback.encoded {
            return;
        }
        self.readback.encoded = false;
        self.readback.pending_timed = self.readback.timed;
        self.readback
            .state
            .store(READBACK_PENDING, Ordering::Release);
        let state = self.readback.state.clone();
        self.readback
            .buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                state.store(
                    if result.is_ok() {
                        READBACK_READY
                    } else {
                        READBACK_FAILED
                    },
                    Ordering::Release,
                );
            });
    }

    /// Take a completed cluster readback without waiting.
    fn collect_readback(&mut self, gpu: &GpuContext) {
        if self.readback.state.load(Ordering::Acquire) == READBACK_PENDING {
            let _ = gpu.device.poll(wgpu::PollType::Poll);
        }
        match self.readback.state.load(Ordering::Acquire) {
            READBACK_READY => {
                let stats = self
                    .readback
                    .buffer
                    .slice(..)
                    .get_mapped_range()
                    .ok()
                    .map(|bytes| {
                        let words: &[u32] = bytemuck::cast_slice(&bytes[..16]);
                        let ticks: &[u64] = bytemuck::cast_slice(&bytes[16..32]);
                        let period = f64::from(gpu.queue.get_timestamp_period());
                        ClusterStats {
                            overflowed_clusters: words[0],
                            longest_list: words[1],
                            stored_entries: words[2],
                            nonempty_clusters: words[3],
                            gpu_nanoseconds: (self.readback.pending_timed && ticks[1] >= ticks[0])
                                .then(|| ((ticks[1] - ticks[0]) as f64 * period) as u64),
                        }
                    });
                self.readback.buffer.unmap();
                if stats.is_some() {
                    self.stats_seen = stats;
                }
                self.readback.state.store(READBACK_IDLE, Ordering::Release);
            }
            READBACK_FAILED => self.readback.state.store(READBACK_IDLE, Ordering::Release),
            _ => {}
        }
    }
}

/// The timestamp query set of the cluster pass and its resolve buffer.
fn cluster_timestamps(device: &wgpu::Device) -> (wgpu::QuerySet, wgpu::Buffer) {
    (
        device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("engine cluster timestamps"),
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        }),
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("engine cluster timestamp resolve"),
            size: 16,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        }),
    )
}

/// Zeroed cluster grid header defaults: no lights, all-lights mode, empty
/// clusters.
fn default_cluster_header() -> [u8; CLUSTER_HEADER_BYTES as usize] {
    let mut header = [0u8; CLUSTER_HEADER_BYTES as usize];
    header[0..16].copy_from_slice(bytemuck::cast_slice(&[
        CLUSTER_DIMS[0],
        CLUSTER_DIMS[1],
        CLUSTER_DIMS[2],
        MAX_LIGHTS_PER_CLUSTER,
    ]));
    header[16..32].copy_from_slice(bytemuck::cast_slice(&[0.1f32, 1.0, 1.0, 0.0]));
    header[48..52].copy_from_slice(&1u32.to_ne_bytes());
    header
}
