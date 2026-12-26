use engine_render_pipeline::*;
use glam::{Mat4, Vec3, Vec4};
use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

/// A horizontal square (`half` metres) facing +Y.
pub(super) fn quad(gpu: &GpuContext, half: f32) -> Arc<GpuMesh> {
    let vertex = |x, z| EngineVertex {
        position: [x, 0.0, z],
        uv: [0.0; 2],
        color: [1.0; 4],
        normal: [0.0, 1.0, 0.0],
    };
    GpuMesh::from_engine_vertices(
        &gpu.device,
        "particle test quad",
        &[
            vertex(-half, -half),
            vertex(half, -half),
            vertex(half, half),
            vertex(-half, half),
        ],
        &[0, 3, 2, 0, 2, 1],
    )
    .unwrap()
}

fn unlit<'a>(id: &'a str, mesh: &Arc<GpuMesh>, world: Mat4, tint: [f32; 3]) -> SceneMesh<'a> {
    SceneMesh {
        id,
        mesh: mesh.clone(),
        world_from_local: world,
        shader: None,
        params: MaterialParams {
            tint: [tint[0], tint[1], tint[2], 1.0],
            unlit: true,
            ..Default::default()
        },
        base_color: None,
        metallic_roughness: None,
        normal_map: None,
        lightmap: None,
    }
}

/// An orthographic camera looking straight down from 10 m, 8 m across.
pub(super) fn top_view(id: ViewId, size: u32) -> ViewData {
    let extent = 8.0;
    let projection = glam::camera::rh::proj::directx::orthographic(
        -extent * 0.5,
        extent * 0.5,
        -extent * 0.5,
        extent * 0.5,
        0.1,
        20.0,
    );
    let world_from_view =
        Mat4::from_translation(Vec3::Y * 10.0) * Mat4::from_rotation_x(-FRAC_PI_2);
    ViewData::new(id, world_from_view, projection, [size; 2], [size; 2]).unwrap()
}

pub(super) fn target(gpu: &GpuContext, size: u32) -> OutputTarget {
    let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some("particle test target"),
        size: wgpu::Extent3d {
            width: size,
            height: size,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    OutputTarget {
        view: texture.create_view(&Default::default()),
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        size: [size; 2],
        viewport: Viewport::full([size; 2]),
    }
}

pub(super) const SEED: u64 = 42;

#[derive(Clone, Copy, Debug)]
pub(super) struct Burst {
    pub smoke: usize,
    pub active: usize,
    pub ticks: usize,
    pub radius: f32,
}

impl Burst {
    pub(super) fn emitters(self) -> Vec<ParticleEmitter> {
        let mut effects = Vec::new();
        for index in 0..self.smoke {
            let tint = Vec4::new(0.65, 0.55, 0.5, 0.08);
            effects.push(ParticleEmitter {
                id: format!("smoke-{index:02}"),
                position: Vec3::new(0.0, 1.0, 0.0),
                seed: SEED as u32 + index as u32,
                soft_distance: 0.5,
                capacity: 32,
                spawn_rate: if index < self.active { 480.0 } else { 0.0 },
                spawn_extent: 0.65,
                speed: [0.0, 0.45],
                lifetime: [0.25; 2],
                gravity: Vec3::ZERO,
                size: [self.radius; 2],
                start_color: tint,
                end_color: tint,
                ..Default::default()
            });
        }
        let cue = |id: &str, x, color| ParticleEmitter {
            id: id.into(),
            position: Vec3::new(x, 2.5, 0.0),
            speed: [0.0; 2],
            capacity: 1,
            size: [0.16; 2],
            spawn_rate: 60.0,
            lifetime: [10.0; 2],
            gravity: Vec3::ZERO,
            start_color: color,
            end_color: color,
            ..Default::default()
        };
        effects.push(ParticleEmitter {
            blend: ParticleBlend::Additive,
            capacity: 8,
            size: [0.055; 2],
            spawn_rate: 480.0,
            spawn_extent: 0.15,
            ..cue("sparks", -3.4, Vec4::new(0.0, 0.0, 3.0, 1.0))
        });
        effects.push(cue("warning", 3.4, Vec4::new(3.0, 0.0, 0.0, 1.0)));
        effects
    }
}

pub(super) fn meshes(quad: &Arc<GpuMesh>, frame: usize) -> [SceneMesh<'static>; 5] {
    let x = (frame as f32 * 0.33).sin();
    let stride = (frame as f32 * 0.7).cos() * 0.13;
    let part = |id: &'static str, dx: f32, z, width, height| {
        let scale = Mat4::from_scale(Vec3::new(width, 1.0, height));
        let world = Mat4::from_translation(Vec3::new(x + dx, 2.0, z)) * scale;
        unlit(id, quad, world, [0.0, 1.0, 0.0])
    };
    [
        unlit("floor", quad, Mat4::from_scale(Vec3::splat(5.0)), [0.1; 3]),
        part("head", 0.0, -0.85, 0.23, 0.23),
        part("body", 0.0, -0.1, 0.42, 0.55),
        part("left", -0.22, 0.8 + stride, 0.16, 0.45),
        part("right", 0.22, 0.8 - stride, 0.16, 0.45),
    ]
}

// Count sample centers in projected quads, before depth, disc or alpha rejection.
pub(super) fn samples(slot: &GpuParticle, radius: f32, size: u32) -> u64 {
    let span = |center: f32| {
        let edge = |p: f32| {
            ((p / 8.0 + 0.5) * size as f32 - 0.5)
                .ceil()
                .clamp(0.0, size as f32) as u64
        };
        edge(center + radius) - edge(center - radius)
    };
    span(slot.position[0]) * span(slot.position[2])
}
