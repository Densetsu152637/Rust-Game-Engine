//! GPU data of the water bodies: grid and river meshes, ocean frame and shore textures, and the
//! per-body uniform.
use super::{GPU_WAVES, GpuBody, Shared, WaterUniform};
use engine_core::Result;
use engine_project::world::water::WaterRenderItem;
use engine_render_pipeline::{EngineVertex, GpuContext, GpuMesh};
use engine_water::{OceanFrame, RiverSpline, WaterShape, Waves};
use std::collections::HashMap;
use std::sync::Arc;

pub(super) fn texture(
    gpu: &GpuContext,
    label: &str,
    size: [u32; 2],
    format: wgpu::TextureFormat,
) -> wgpu::Texture {
    gpu.device.create_texture(&wgpu::TextureDescriptor {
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
}

pub(super) fn upload(
    gpu: &GpuContext,
    texture: &wgpu::Texture,
    size: [u32; 2],
    texel: u32,
    data: &[u8],
) {
    gpu.queue.write_texture(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        data,
        wgpu::TexelCopyBufferLayout {
            offset: 0,
            bytes_per_row: Some(size[0] * texel),
            rows_per_image: Some(size[1]),
        },
        wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
    );
}

/// The unit `n` x `n` cell grid oceans and lakes are drawn with (cached per `n`).
fn grid(grids: &mut HashMap<u32, Arc<GpuMesh>>, gpu: &GpuContext, n: u32) -> Result<Arc<GpuMesh>> {
    if let Some(mesh) = grids.get(&n) {
        return Ok(mesh.clone());
    }
    let side = n + 1;
    let mut vertices = Vec::with_capacity((side * side) as usize);
    for j in 0..side {
        for i in 0..side {
            let (u, v) = (i as f32 / n as f32, j as f32 / n as f32);
            vertices.push(EngineVertex {
                position: [u, 0.0, v],
                uv: [u, v],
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
    let mesh = GpuMesh::from_engine_vertices(&gpu.device, "world.water grid", &vertices, &indices)?;
    grids.insert(n, mesh.clone());
    Ok(mesh)
}

/// The ribbon mesh of a river, `across` quads wide.
fn river_mesh(gpu: &GpuContext, river: &RiverSpline, across: u32) -> Result<Arc<GpuMesh>> {
    let (positions, uvs, indices) = river.ribbon(across);
    let vertices: Vec<EngineVertex> = positions
        .iter()
        .zip(&uvs)
        .map(|(p, uv)| EngineVertex {
            position: p.to_array(),
            uv: *uv,
            color: [1.0; 4],
            normal: [0.0, 1.0, 0.0],
        })
        .collect();
    Ok(GpuMesh::from_engine_vertices(
        &gpu.device,
        "world.water river",
        &vertices,
        &indices,
    )?)
}

/// A body's mesh and uniform buffer, with no ocean or shore textures yet.
fn new_body(
    grids: &mut HashMap<u32, Arc<GpuMesh>>,
    gpu: &GpuContext,
    item: &WaterRenderItem,
) -> Result<GpuBody> {
    let mesh = match &item.surface.shape {
        WaterShape::River(river) => {
            river_mesh(gpu, river, (item.grid_resolution / 8).clamp(1, 32))?
        }
        _ => grid(grids, gpu, item.grid_resolution)?,
    };
    let uniform = gpu.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("world.water uniform"),
        size: std::mem::size_of::<WaterUniform>() as u64,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    Ok(GpuBody {
        revision: item.revision,
        uniform,
        mesh,
        ocean: None,
        shore: None,
    })
}

/// Uploads the ocean frame when it changed (recreating the textures when its resolution
/// changed); returns the number of uploads.
fn sync_ocean(gpu: &GpuContext, body: &mut GpuBody, frame: &OceanFrame) -> u64 {
    let n = frame.resolution();
    let key = frame.time().to_bits() as usize + 1;
    let size = [n as u32; 2];
    let ocean = match &mut body.ocean {
        Some(ocean) if ocean.0 == n => ocean,
        slot => slot.insert((
            n,
            texture(
                gpu,
                "world.water ocean displacement",
                size,
                wgpu::TextureFormat::Rgba32Float,
            ),
            texture(
                gpu,
                "world.water ocean normal",
                size,
                wgpu::TextureFormat::Rgba32Float,
            ),
            0,
        )),
    };
    if ocean.3 == key {
        return 0;
    }
    let (displacement, normal) = frame.gpu_textures();
    upload(gpu, &ocean.1, size, 16, bytemuck::cast_slice(&displacement));
    upload(gpu, &ocean.2, size, 16, bytemuck::cast_slice(&normal));
    ocean.3 = key;
    1
}

/// Uploads the shore attenuation grid when its contents changed; returns the number of
/// uploads.
fn sync_shore(gpu: &GpuContext, body: &mut GpuBody, item: &WaterRenderItem) -> u64 {
    let Some(grid) = &item.shore else {
        body.shore = None;
        return 0;
    };
    let key = grid.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, v| {
        (h ^ (u64::from(v[0].to_bits()) << 32 | u64::from(v[1].to_bits())))
            .wrapping_mul(0x0100_0000_01b3)
    }) as usize;
    if body.shore.as_ref().is_some_and(|s| s.1 == key) {
        return 0;
    }
    let side = item.grid_resolution + 1;
    let shore = texture(
        gpu,
        "world.water shore",
        [side; 2],
        wgpu::TextureFormat::Rg32Float,
    );
    upload(
        gpu,
        &shore,
        [side; 2],
        8,
        bytemuck::cast_slice(grid.as_slice()),
    );
    body.shore = Some((shore, key));
    1
}

/// The uniform of `item` (`shore`: whether the body has a shore texture).
fn water_uniform(item: &WaterRenderItem, shore: bool) -> WaterUniform {
    let optics = &item.surface.optics;
    let (mode, waves, patch, ocean_n) = match (&item.surface.shape, &item.surface.waves) {
        (WaterShape::River(_), _) => (3.0, Vec::new(), 1.0, 1.0),
        (_, Waves::Flat) => (0.0, Vec::new(), 1.0, 1.0),
        (_, Waves::Gerstner(set)) => (1.0, set.gpu_params(), 1.0, 1.0),
        (_, Waves::Ocean(frame)) => (
            2.0,
            Vec::new(),
            frame.patch_length(),
            frame.resolution() as f32,
        ),
    };
    let rgb_w = |rgb: [f32; 3], w: f32| [rgb[0], rgb[1], rgb[2], w];
    let mut u = WaterUniform {
        world_from_local: item.world_from_local,
        params: [
            item.half_extent[0],
            item.half_extent[1],
            item.grid_resolution as f32,
            mode,
        ],
        params2: [
            item.surface.time,
            waves.len().min(GPU_WAVES) as f32,
            patch,
            ocean_n,
        ],
        shallow: rgb_w(optics.shallow_color, optics.refraction),
        deep: rgb_w(optics.deep_color, optics.roughness),
        absorption: rgb_w(optics.absorption, optics.foam_threshold),
        foam: rgb_w(optics.foam_color, optics.foam_intensity),
        fog: rgb_w(optics.fog_color, optics.fog_density),
        shore: [
            if item.surface.shoreline.enabled {
                item.surface.shoreline.foam_depth
            } else {
                0.0
            },
            f32::from(u8::from(shore)),
            0.0,
            0.0,
        ],
        waves_a: [[0.0; 4]; GPU_WAVES],
        waves_b: [[0.0; 4]; GPU_WAVES],
    };
    for (i, (a, b)) in waves.iter().take(GPU_WAVES).enumerate() {
        u.waves_a[i] = *a;
        u.waves_b[i] = *b;
    }
    u
}

/// Refreshes the textures and uniform of an existing body; returns the number of uploads.
fn refresh(gpu: &GpuContext, body: &mut GpuBody, item: &WaterRenderItem) -> u64 {
    let mut uploads = 0;
    if let Waves::Ocean(frame) = &item.surface.waves {
        uploads += sync_ocean(gpu, body, frame);
    } else {
        body.ocean = None;
    }
    uploads += sync_shore(gpu, body, item);
    let uniform = water_uniform(item, body.shore.is_some());
    gpu.queue
        .write_buffer(&body.uniform, 0, bytemuck::bytes_of(&uniform));
    uploads
}

impl Shared {
    /// Creates or refreshes the GPU data of `item`; returns the number of texture uploads.
    pub(super) fn sync_body(&mut self, gpu: &GpuContext, item: &WaterRenderItem) -> Result<u64> {
        match self.bodies.get_mut(&item.id) {
            Some(body) if body.revision == item.revision => Ok(refresh(gpu, body, item)),
            _ => {
                let mut body = new_body(&mut self.grids, gpu, item)?;
                let uploads = refresh(gpu, &mut body, item);
                self.bodies.insert(item.id.clone(), body);
                Ok(uploads)
            }
        }
    }
}
