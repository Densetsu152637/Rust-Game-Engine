//! Uploads of one terrain: heights, splat weights, holes and layer albedo textures, its bind
//! group and its per-frame uniform; and the shared patch meshes.
use super::{ALBEDO_MIPS, ALBEDO_SIZE, GpuTerrain, LayerKey, Prepared, TerrainUniform};
use crate::WorldRenderError;
use engine_core::Result;
use engine_project::world::terrain::{ResolvedLayer, TerrainRenderItem};
use engine_render_pipeline::{EngineVertex, GpuContext, GpuMesh};
use engine_terrain::{Heightfield, LodLayout, MAX_LAYERS};
use glam::Mat4;
use std::sync::Arc;

fn create_texture(
    gpu: &GpuContext,
    label: &str,
    size: [u32; 2],
    layers: u32,
    mips: u32,
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: layers,
        },
        mip_level_count: mips,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

/// The texels of one [`write`]: a mip level of one array layer.
#[derive(Clone, Copy)]
struct Region {
    mip: u32,
    layer: u32,
    size: [u32; 2],
    texel_bytes: u32,
}

impl Region {
    /// The whole of a single-layer, single-mip texture.
    fn whole(size: [u32; 2], texel_bytes: u32) -> Self {
        Self {
            mip: 0,
            layer: 0,
            size,
            texel_bytes,
        }
    }
}

fn write(gpu: &GpuContext, texture: &wgpu::Texture, region: Region, data: &[u8]) {
    let Region {
        mip,
        layer,
        size,
        texel_bytes,
    } = region;
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: mip,
            origin: wgpu::Origin3d {
                x: 0,
                y: 0,
                z: layer,
            },
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * texel_bytes),
            rows_per_image: Some(size[1]),
        },
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
}

/// Nearest-resampled `ALBEDO_SIZE`^2 RGBA8 of a layer image (white without one).
fn albedo_base(layer: &ResolvedLayer) -> Vec<u8> {
    let n = ALBEDO_SIZE as usize;
    let mut out = vec![255u8; n * n * 4];
    let Some(image) = &layer.image else {
        return out;
    };
    let (w, h) = (image.width as usize, image.height as usize);
    if w == 0 || h == 0 || image.pixels.len() < w * h * 4 {
        return out;
    }
    for y in 0..n {
        for x in 0..n {
            let (sx, sy) = (x * w / n, y * h / n);
            let from = (sy * w + sx) * 4;
            out[(y * n + x) * 4..(y * n + x) * 4 + 4]
                .copy_from_slice(&image.pixels[from..from + 4]);
        }
    }
    out
}

fn downsample(level: &[u8], size: usize) -> Vec<u8> {
    let half = size / 2;
    let mut out = vec![0u8; half * half * 4];
    for y in 0..half {
        for x in 0..half {
            for c in 0..4 {
                let at = |xx: usize, yy: usize| level[(yy * size + xx) * 4 + c] as u32;
                let sum = at(2 * x, 2 * y)
                    + at(2 * x + 1, 2 * y)
                    + at(2 * x, 2 * y + 1)
                    + at(2 * x + 1, 2 * y + 1);
                out[(y * half + x) * 4 + c] = sum.div_ceil(4).min(255) as u8;
            }
        }
    }
    out
}

/// The `n` x `n` cell patch every terrain node instances.
pub(super) fn patch_mesh(gpu: &GpuContext, n: u32) -> Result<Arc<GpuMesh>> {
    let side = n + 1;
    let mut vertices = Vec::with_capacity((side * side) as usize);
    for j in 0..side {
        for i in 0..side {
            vertices.push(EngineVertex {
                position: [i as f32, 0.0, j as f32],
                uv: [0.0; 2],
                color: [1.0; 4],
                normal: [0.0, 1.0, 0.0],
            });
        }
    }
    let mut indices = Vec::with_capacity((n * n * 6) as usize);
    for j in 0..n {
        for i in 0..n {
            let a = j * side + i;
            let (b, c) = (a + side, a + 1);
            indices.extend_from_slice(&[a, b, c, b, b + 1, c]);
        }
    }
    Ok(GpuMesh::from_engine_vertices(
        &gpu.device,
        "world.terrain patch",
        &vertices,
        &indices,
    )?)
}

/// The heightfield's splat weights as two RGBA8 textures (layers 0-3 and 4-7).
fn splat_textures(gpu: &GpuContext, field: &Heightfield, size: [u32; 2]) -> Vec<wgpu::Texture> {
    let n = field.layers().len();
    let mut splat = [
        vec![0u8; field.sample_count() * 4],
        vec![0u8; field.sample_count() * 4],
    ];
    for (sample, weights) in field.splat().chunks_exact(n).enumerate() {
        for (layer, &w) in weights.iter().enumerate() {
            splat[layer / 4][sample * 4 + layer % 4] = w;
        }
    }
    let mut splats = Vec::new();
    for data in &splat {
        let texture = create_texture(
            gpu,
            "world.terrain splat",
            size,
            1,
            1,
            wgpu::TextureFormat::Rgba8Unorm,
        );
        write(gpu, &texture, Region::whole(size, 4), data);
        splats.push(texture);
    }
    splats
}

/// The mip-mapped layer albedo array (white for layers without an image).
fn albedo_texture(gpu: &GpuContext, layers: &[ResolvedLayer]) -> wgpu::Texture {
    let albedo = create_texture(
        gpu,
        "world.terrain albedo",
        [ALBEDO_SIZE; 2],
        MAX_LAYERS as u32,
        ALBEDO_MIPS,
        wgpu::TextureFormat::Rgba8UnormSrgb,
    );
    for layer in 0..MAX_LAYERS {
        let mut level = layers.get(layer).map_or_else(
            || vec![255u8; (ALBEDO_SIZE * ALBEDO_SIZE * 4) as usize],
            albedo_base,
        );
        let mut edge = ALBEDO_SIZE as usize;
        for mip in 0..ALBEDO_MIPS {
            let region = Region {
                mip,
                layer: layer as u32,
                size: [edge as u32; 2],
                texel_bytes: 4,
            };
            write(gpu, &albedo, region, &level);
            if edge > 1 {
                level = downsample(&level, edge);
                edge /= 2;
            }
        }
    }
    albedo
}

/// The terrain's textures, in bind order: heights, splat 0-3, splat 4-7, holes, albedo.
struct Textures {
    heights: wgpu::Texture,
    splats: Vec<wgpu::Texture>,
    holes: wgpu::Texture,
    albedo: wgpu::Texture,
}

fn textures(gpu: &GpuContext, item: &TerrainRenderItem) -> Textures {
    let field = &item.field;
    let size = [field.columns(), field.rows()];
    let heights = create_texture(
        gpu,
        "world.terrain heights",
        size,
        1,
        1,
        wgpu::TextureFormat::R32Float,
    );
    write(
        gpu,
        &heights,
        Region::whole(size, 4),
        bytemuck::cast_slice(field.heights()),
    );
    let splats = splat_textures(gpu, field, size);
    let cells = [size[0] - 1, size[1] - 1];
    let hole_bytes: Vec<u8> = field
        .hole_flags()
        .iter()
        .map(|&h| if h { 255 } else { 0 })
        .collect();
    let holes = create_texture(
        gpu,
        "world.terrain holes",
        cells,
        1,
        1,
        wgpu::TextureFormat::R8Unorm,
    );
    write(gpu, &holes, Region::whole(cells, 1), &hole_bytes);
    let albedo = albedo_texture(gpu, &item.layers);
    Textures {
        heights,
        splats,
        holes,
        albedo,
    }
}

fn bind_group(
    gpu: &GpuContext,
    prepared: &Prepared,
    uniform: &wgpu::Buffer,
    textures: &Textures,
) -> wgpu::BindGroup {
    let view = |t: &wgpu::Texture| t.create_view(&Default::default());
    let albedo_view = textures.albedo.create_view(&wgpu::TextureViewDescriptor {
        dimension: Some(wgpu::TextureViewDimension::D2Array),
        ..Default::default()
    });
    let views = [
        view(&textures.heights),
        view(&textures.splats[0]),
        view(&textures.splats[1]),
        view(&textures.holes),
    ];
    let mut entries = vec![wgpu::BindGroupEntry {
        binding: 0,
        resource: uniform.as_entire_binding(),
    }];
    for (binding, view) in (1..).zip(&views) {
        entries.push(wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(view),
        });
    }
    entries.extend([
        wgpu::BindGroupEntry {
            binding: 5,
            resource: wgpu::BindingResource::TextureView(&albedo_view),
        },
        wgpu::BindGroupEntry {
            binding: 6,
            resource: wgpu::BindingResource::Sampler(&prepared.clamp),
        },
        wgpu::BindGroupEntry {
            binding: 7,
            resource: wgpu::BindingResource::Sampler(&prepared.repeat),
        },
    ]);
    gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("world.terrain"),
        layout: &prepared.layout,
        entries: &entries,
    })
}

/// The LOD layout of `item`, or why its settings do not fit the heightfield.
pub(super) fn lod_layout(item: &TerrainRenderItem) -> Result<LodLayout, WorldRenderError> {
    LodLayout::for_heightfield(&item.field, &item.lod).map_err(|reason| {
        WorldRenderError::TerrainLod {
            id: item.id.clone(),
            reason,
        }
    })
}

/// Uploads every texture of `item` and creates its uniform buffer and bind group.
pub(super) fn upload(
    gpu: &GpuContext,
    prepared: &Prepared,
    item: &TerrainRenderItem,
    layers: Vec<LayerKey>,
) -> Result<GpuTerrain> {
    let textures = textures(gpu, item);
    let uniform = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("world.terrain uniform"),
        size: std::mem::size_of::<TerrainUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let bind = bind_group(gpu, prepared, &uniform, &textures);
    let layout = lod_layout(item)?;
    let Textures {
        heights,
        splats,
        holes,
        albedo,
    } = textures;
    let mut kept = vec![heights, holes, albedo];
    kept.extend(splats);
    Ok(GpuTerrain {
        field: item.field.clone(),
        revision: item.field.revision(),
        layers,
        lod: item.lod,
        layout,
        uniform,
        bind,
        _textures: kept,
    })
}

/// Writes `item`'s uniform (transforms, dimensions, layer tints and tiling) into `terrain`.
pub(super) fn write_uniform(
    gpu: &GpuContext,
    terrain: &GpuTerrain,
    item: &TerrainRenderItem,
    previous_world_from_local: [[f32; 4]; 4],
) {
    let world_from_local = Mat4::from_cols_array_2d(&item.world_from_local);
    let mut uniform = TerrainUniform {
        world_from_local: item.world_from_local,
        normal_from_local: world_from_local.inverse().transpose().to_cols_array_2d(),
        previous_world_from_local,
        dims: [
            item.field.columns(),
            item.field.rows(),
            item.layers.len().min(MAX_LAYERS) as u32,
            0,
        ],
        params: [item.field.spacing(), 0.0, 0.0, 0.0],
        tints: [[0.0; 4]; MAX_LAYERS],
        layers: [[1.0, 0.0, 0.0, 0.0]; MAX_LAYERS],
    };
    for (i, layer) in item.layers.iter().take(MAX_LAYERS).enumerate() {
        uniform.tints[i] = layer.tint;
        uniform.layers[i] = [
            layer.uv_tiling,
            f32::from(u8::from(layer.image.is_some())),
            0.0,
            0.0,
        ];
    }
    gpu.queue
        .write_buffer(&terrain.uniform, 0, bytemuck::bytes_of(&uniform));
}
