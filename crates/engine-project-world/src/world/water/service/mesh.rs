//! CPU fallback geometry: the shoreline grid and the surface mesh.
use super::super::component::WaterKind;
use super::{Body, Ground, local_ground};
use crate::content::{Mesh, Vertex};
use engine_water::{WaterShape, Waves};
use glam::{Vec2, Vec3};
use std::sync::Arc;

/// Per-vertex `(amplitude, foam)` over the body's grid, or `None` without ground under it.
pub(super) fn shore_grid(ground: &Ground, body: &Body) -> Option<Arc<Vec<[f32; 2]>>> {
    if !body.component.shoreline.use_terrain
        || !body.component.shoreline.enabled
        || ground.terrains.is_empty()
        || body.component.kind == WaterKind::River
    {
        return None;
    }
    let n = body.component.grid_resolution;
    let half = Vec2::from(body.component.half_extent);
    let sampler = local_ground(ground, body);
    let settings = body.component.shoreline.settings();
    let mut any = false;
    let grid = (0..=n)
        .flat_map(|j| (0..=n).map(move |i| (i, j)))
        .map(|(i, j)| {
            let p = grid_point(half, n, i, j);
            let depth = sampler(p.x, p.y).map(|g| -g);
            any |= depth.is_some();
            let a = settings.attenuation(depth);
            [a.amplitude, a.foam]
        })
        .collect();
    any.then(|| Arc::new(grid))
}

/// Rest position of grid vertex `(i, j)` (local XZ).
pub fn grid_point(half: Vec2, n: u32, i: u32, j: u32) -> Vec2 {
    Vec2::new(
        -half.x + 2.0 * half.x * i as f32 / n as f32,
        -half.y + 2.0 * half.y * j as f32 / n as f32,
    )
}

pub(super) fn surface_mesh(body: &Body, shore: Option<&[[f32; 2]]>) -> Mesh {
    let optics = &body.surface.optics;
    let shallow = Vec3::from(optics.shallow_color);
    let deep = Vec3::from(optics.deep_color);
    let foam_color = Vec3::from(optics.foam_color);
    let color = |foam: f32, shallowness: f32| {
        let c = deep.lerp(shallow, shallowness.clamp(0.0, 1.0));
        let c = c.lerp(foam_color, (foam * optics.foam_intensity).clamp(0.0, 1.0));
        [c.x, c.y, c.z, 1.0]
    };
    if let WaterShape::River(river) = &body.surface.shape {
        let across = (body.component.grid_resolution / 8).clamp(1, 32);
        let (positions, uvs, indices) = river.ribbon(across);
        return Mesh {
            normals: vec![[0.0, 1.0, 0.0]; positions.len()],
            uv2: Vec::new(),
            vertices: positions
                .iter()
                .zip(&uvs)
                .map(|(p, uv)| Vertex {
                    position: p.to_array(),
                    uv: *uv,
                    color: color(0.0, 0.6),
                })
                .collect(),
            indices,
        };
    }
    let n = body.component.grid_resolution;
    let half = Vec2::from(body.component.half_extent);
    let t = body.surface.time;
    let side = n + 1;
    let mut vertices = Vec::with_capacity((side * side) as usize);
    let mut normals = Vec::with_capacity(vertices.capacity());
    for j in 0..side {
        for i in 0..side {
            let x0 = grid_point(half, n, i, j);
            let [scale, shore_foam] = shore.map_or([1.0, 0.0], |s| s[(j * side + i) as usize]);
            let (offset, normal, det) = match &body.surface.waves {
                Waves::Flat => (Vec3::ZERO, Vec3::Y, 1.0),
                Waves::Gerstner(set) => {
                    let p = set.evaluate(x0, t, scale);
                    let j = glam::Mat2::IDENTITY + p.jacobian;
                    (p.offset, p.normal(), j.determinant())
                }
                Waves::Ocean(frame) => {
                    let p = frame.at_rest(x0);
                    (
                        p.offset * scale,
                        Vec3::Y.lerp(p.normal, scale).normalize_or(Vec3::Y),
                        1.0 + (p.determinant - 1.0) * scale,
                    )
                }
            };
            let foam = optics.crest_foam(det).max(shore_foam);
            vertices.push(Vertex {
                position: [x0.x + offset.x, offset.y, x0.y + offset.z],
                uv: [i as f32 / n as f32, j as f32 / n as f32],
                color: color(foam, 1.0 - scale),
            });
            normals.push(normal.to_array());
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
    Mesh {
        normals,
        uv2: Vec::new(),
        vertices,
        indices,
    }
}
