use super::{REGIONS, markings};
use engine_project::Camera2D;
use engine_project::content::{Mesh, Texture, Vertex};
use engine_project::rendering3d::{MeshDraw3D, MeshMaterial, SceneRenderFrame};
use engine_project::runtime::RenderFrame;
use glam::{Mat4, Vec3};
use std::sync::Arc;

fn texture(region: u8, edge: u32) -> Arc<Texture> {
    let mut pixels = Vec::with_capacity(edge as usize * edge as usize * 4);
    for y in 0..edge {
        for x in 0..edge {
            pixels.extend_from_slice(&markings::texel(region, x, y));
        }
    }
    Arc::new(Texture {
        width: edge,
        height: edge,
        pixels,
    })
}

pub(super) fn center(region: u8) -> f32 {
    f32::from(region) * 8.0
}

pub(super) fn panels(edge: u32, resolution: [u32; 2]) -> SceneRenderFrame {
    let mesh = Arc::new(Mesh {
        vertices: [[0., 0.], [1., 0.], [1., 1.], [0., 1.]]
            .map(|[u, v]| Vertex {
                position: [2. * u - 1., 2. * v - 1., 0.],
                uv: [u, v],
                color: [1.; 4],
            })
            .to_vec(),
        indices: vec![0, 1, 2, 0, 2, 3],
        ..Default::default()
    });
    let mut frame = SceneRenderFrame::from(RenderFrame {
        camera: Camera2D {
            logical_size: resolution,
            ..Default::default()
        },
        draws: Vec::new(),
    });
    frame.meshes = (0..REGIONS)
        .map(|region| MeshDraw3D {
            id: format!("scale-{region}"),
            mesh: mesh.clone(),
            texture: Some(texture(region, edge)),
            metallic_roughness_texture: None,
            normal_texture: None,
            model: Mat4::from_translation(Vec3::X * center(region)).to_cols_array_2d(),
            material: MeshMaterial {
                unlit: true,
                ..Default::default()
            },
            shader: None,
            lightmap: None,
        })
        .collect();
    frame
}
