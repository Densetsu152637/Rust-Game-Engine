//! Shared GPU objects of lighting.

use super::CLUSTER_COUNT;
use super::resources::READBACK_IDLE;
use super::sky::{create_cloud_shadow_map, create_volume};
use super::view::ViewLighting;
use crate::error::{Context, Result};
use crate::shader::{CLUSTERS_WGSL, ShaderComposer};
use crate::view::VIEW_UNIFORM_BYTES;
use engine_render_wgpu::GpuContext;
use std::sync::atomic::Ordering;

/// Shared GPU objects of lighting: the cluster pass, the samplers and the
/// placeholders of inputs a view does not have.
pub(crate) struct LightingRenderer {
    cluster_pipeline: wgpu::ComputePipeline,
    pub(super) compute_view_layout: wgpu::BindGroupLayout,
    pub(super) compute_lists_layout: wgpu::BindGroupLayout,
    pub(super) sampler: wgpu::Sampler,
    pub(super) timestamps: bool,
    /// 1x1 screen-lighting placeholders holding
    /// [`crate::targets::SCREEN_LIGHTING_DEFAULTS`].
    pub(super) screen_defaults: [wgpu::TextureView; 4],
    /// Linear, clamped sampler of the sky volume and the clouds' shadow map.
    pub(super) sky_sampler: wgpu::Sampler,
    /// 1x1x1 placeholder of the sky volume and the froxel grid of the fog, never
    /// sampled: `EngineSky` is zero with it, and the fog has no grid.
    pub(super) sky_default: wgpu::TextureView,
    /// 1x1 shadow map of the clouds, never sampled for the same reason.
    pub(super) cloud_shadow_default: wgpu::TextureView,
    /// 1x1 decal material of a view whose decals change no surface.
    pub(super) decal_default: wgpu::TextureView,
}

impl LightingRenderer {
    pub fn new(gpu: &GpuContext) -> Result<Self> {
        let device = &gpu.device;
        let entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::COMPUTE,
            ty,
            count: None,
        };
        let storage = |read_only| wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        };
        let compute_view_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("engine cluster view"),
                entries: &[
                    entry(
                        0,
                        wgpu::BindingType::Buffer {
                            ty: wgpu::BufferBindingType::Uniform,
                            has_dynamic_offset: false,
                            min_binding_size: wgpu::BufferSize::new(VIEW_UNIFORM_BYTES),
                        },
                    ),
                    entry(1, storage(true)),
                ],
            });
        let compute_lists_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("engine cluster lists"),
                entries: &[
                    entry(0, storage(false)),
                    entry(1, storage(false)),
                    entry(2, storage(false)),
                ],
            });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("engine cluster pass"),
            bind_group_layouts: &[Some(&compute_view_layout), Some(&compute_lists_layout)],
            immediate_size: 0,
        });
        let source = ShaderComposer::new().compose(CLUSTERS_WGSL)?;
        let cluster_pipeline = crate::scoped(device, || {
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("engine clusters"),
                source: wgpu::ShaderSource::Wgsl(source.into()),
            });
            Ok(
                device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some("engine clusters"),
                    layout: Some(&layout),
                    module: &module,
                    entry_point: Some("build"),
                    compilation_options: Default::default(),
                    cache: None,
                }),
            )
        })
        .context("creating the light cluster pass")?;
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("engine shadow comparison"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            compare: Some(wgpu::CompareFunction::LessEqual),
            ..Default::default()
        });
        let screen_defaults = screen_lighting_defaults(gpu);
        let sky_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("engine sky"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            cluster_pipeline,
            compute_view_layout,
            compute_lists_layout,
            sampler,
            timestamps: device.features().contains(wgpu::Features::TIMESTAMP_QUERY),
            screen_defaults,
            sky_sampler,
            sky_default: create_volume(device, "engine sky default", [1; 3]),
            cloud_shadow_default: create_cloud_shadow_map(device, "engine cloud shadow default", 1),
            decal_default: decal_material_default(gpu),
        })
    }

    /// Build `state`'s cluster lists (the `engine.lights.clusters` node).
    pub fn encode_clusters(&self, encoder: &mut wgpu::CommandEncoder, state: &mut ViewLighting) {
        let readback = state.readback.state.load(Ordering::Acquire) == READBACK_IDLE;
        let timestamps = state.timestamps.as_ref().filter(|_| readback);
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("engine.lights.clusters"),
                timestamp_writes: timestamps.map(|t| wgpu::ComputePassTimestampWrites {
                    query_set: &t.0,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: Some(1),
                }),
            });
            pass.set_pipeline(&self.cluster_pipeline);
            pass.set_bind_group(0, &state.compute_view, &[]);
            pass.set_bind_group(1, &state.compute_lists, &[]);
            pass.dispatch_workgroups(CLUSTER_COUNT.div_ceil(64), 1, 1);
        }
        if readback {
            encoder.copy_buffer_to_buffer(&state.stats, 0, &state.readback.buffer, 0, 16);
            if let Some((queries, resolve)) = timestamps {
                encoder.resolve_query_set(queries, 0..2, resolve, 0);
                encoder.copy_buffer_to_buffer(resolve, 0, &state.readback.buffer, 16, 16);
            }
            state.readback.encoded = true;
            state.readback.timed = timestamps.is_some();
        }
    }
}

/// 1x1 textures holding [`crate::targets::SCREEN_LIGHTING_DEFAULTS`], one
/// per screen-lighting target.
fn screen_lighting_defaults(gpu: &GpuContext) -> [wgpu::TextureView; 4] {
    let device = &gpu.device;
    crate::targets::SCREEN_LIGHTING_DEFAULTS.map(|value| {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("engine screen lighting default"),
            size: wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: crate::targets::SCREEN_LIGHTING_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let half: Vec<u8> = value
            .iter()
            .flat_map(|v| f32_to_f16(*v).to_le_bytes())
            .collect();
        gpu.queue.write_texture(
            texture.as_image_copy(),
            &half,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(8),
                rows_per_image: Some(1),
            },
            wgpu::Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        texture.create_view(&Default::default())
    })
}

/// A 1x1 [`crate::targets::DecalMaterial`] view holding the values the decal pass
/// clears to: the whole weight stays with the surface.
fn decal_material_default(gpu: &GpuContext) -> wgpu::TextureView {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("engine decal material default"),
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 2,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::targets::DECAL_MATERIAL_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let texels: Vec<u8> = [0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0]
        .into_iter()
        .flat_map(|v| f32_to_f16(v).to_le_bytes())
        .collect();
    gpu.queue.write_texture(
        texture.as_image_copy(),
        &texels,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(8),
            rows_per_image: Some(1),
        },
        texture.size(),
    );
    texture.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    })
}

/// IEEE half of a finite `value` (mantissa truncated; exact for the
/// placeholder values of this module).
fn f32_to_f16(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let mantissa = bits & 0x007f_ffff;
    if value == 0.0 || exponent <= 0 {
        return sign;
    }
    if exponent >= 31 {
        return sign | 0x7c00;
    }
    sign | ((exponent as u16) << 10) | ((mantissa >> 13) as u16)
}
