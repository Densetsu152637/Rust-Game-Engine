//! The `engine::view` and cluster-pass bind groups.

use super::renderer::LightingRenderer;
use super::resources::Atlas;
use super::sky::SKY_UNIFORM_BYTES;
use crate::context::PipelineLayouts;
use crate::fog::FOG_VIEW_UNIFORM_BYTES;

/// Buffers, sampler and views the lighting bind groups bind.
pub(super) struct Parts<'a> {
    pub(super) uniform: &'a wgpu::Buffer,
    pub(super) lights: &'a wgpu::Buffer,
    pub(super) shadows: &'a wgpu::Buffer,
    pub(super) grid: &'a wgpu::Buffer,
    pub(super) lists: &'a wgpu::Buffer,
    pub(super) sampler: &'a wgpu::Sampler,
    pub(super) screen: &'a [wgpu::TextureView; 4],
    pub(super) sky_uniform: &'a wgpu::Buffer,
    pub(super) sky_sampler: &'a wgpu::Sampler,
    pub(super) fog_uniform: &'a wgpu::Buffer,
    /// The froxel grid of the fog, or a placeholder.
    pub(super) fog_light: &'a wgpu::TextureView,
    /// The normal and roughness response of the decals, or a placeholder.
    pub(super) decals: &'a wgpu::TextureView,
}

/// The textures that differ between the view groups of one view.
pub(super) struct Maps<'a> {
    pub(super) atlas: &'a Atlas,
    pub(super) sky: &'a wgpu::TextureView,
    pub(super) cloud_shadows: &'a wgpu::TextureView,
}

pub(super) fn view_group(
    device: &wgpu::Device,
    layouts: &PipelineLayouts,
    parts: &Parts<'_>,
    maps: &Maps<'_>,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("engine view"),
        layout: &layouts.view,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: parts.uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: parts.lights.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: parts.shadows.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::TextureView(&maps.atlas.array_view),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: parts.grid.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: parts.lists.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 6,
                resource: wgpu::BindingResource::Sampler(parts.sampler),
            },
            wgpu::BindGroupEntry {
                binding: 7,
                resource: wgpu::BindingResource::TextureView(&parts.screen[0]),
            },
            wgpu::BindGroupEntry {
                binding: 8,
                resource: wgpu::BindingResource::TextureView(&parts.screen[1]),
            },
            wgpu::BindGroupEntry {
                binding: 9,
                resource: wgpu::BindingResource::TextureView(&parts.screen[2]),
            },
            wgpu::BindGroupEntry {
                binding: 10,
                resource: wgpu::BindingResource::TextureView(&parts.screen[3]),
            },
            wgpu::BindGroupEntry {
                binding: 11,
                resource: parts.sky_uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 12,
                resource: wgpu::BindingResource::TextureView(maps.sky),
            },
            wgpu::BindGroupEntry {
                binding: 13,
                resource: wgpu::BindingResource::Sampler(parts.sky_sampler),
            },
            wgpu::BindGroupEntry {
                binding: 14,
                resource: wgpu::BindingResource::TextureView(maps.cloud_shadows),
            },
            wgpu::BindGroupEntry {
                binding: 15,
                resource: wgpu::BindingResource::TextureView(parts.decals),
            },
            wgpu::BindGroupEntry {
                binding: 16,
                resource: parts.fog_uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 17,
                resource: wgpu::BindingResource::TextureView(parts.fog_light),
            },
        ],
    })
}

pub(super) fn compute_groups(
    device: &wgpu::Device,
    renderer: &LightingRenderer,
    parts: &Parts<'_>,
    stats: &wgpu::Buffer,
) -> (wgpu::BindGroup, wgpu::BindGroup) {
    let view = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("engine cluster view"),
        layout: &renderer.compute_view_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: parts.uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: parts.lights.as_entire_binding(),
            },
        ],
    });
    let lists = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("engine cluster lists"),
        layout: &renderer.compute_lists_layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: parts.grid.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: parts.lists.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: stats.as_entire_binding(),
            },
        ],
    });
    (view, lists)
}

/// The `engine::view` layout entries 4..=17 (cluster grid, cluster lists,
/// shadow comparison sampler, the four screen-lighting textures, the sky
/// uniform, volume and sampler, the clouds' shadow map, the decal material, the
/// fog uniform and its froxel grid) appended to the view layout.
pub(crate) fn view_layout_entries(
    visibility: wgpu::ShaderStages,
) -> [wgpu::BindGroupLayoutEntry; 14] {
    let storage = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let screen = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    };
    let uniform = |binding, bytes| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(bytes),
        },
        count: None,
    };
    let volume = |binding| wgpu::BindGroupLayoutEntry {
        binding,
        visibility,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D3,
            multisampled: false,
        },
        count: None,
    };
    [
        storage(4),
        storage(5),
        wgpu::BindGroupLayoutEntry {
            binding: 6,
            visibility,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Comparison),
            count: None,
        },
        screen(7),
        screen(8),
        screen(9),
        screen(10),
        uniform(11, SKY_UNIFORM_BYTES),
        volume(12),
        wgpu::BindGroupLayoutEntry {
            binding: 13,
            visibility,
            ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
            count: None,
        },
        // Filterable like the screen-lighting textures.
        screen(14),
        wgpu::BindGroupLayoutEntry {
            binding: 15,
            visibility,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2Array,
                multisampled: false,
            },
            count: None,
        },
        uniform(16, FOG_VIEW_UNIFORM_BYTES),
        volume(17),
    ]
}
