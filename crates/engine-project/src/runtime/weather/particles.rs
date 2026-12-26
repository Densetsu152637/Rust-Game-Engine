//! A single depth-tested, blended mesh for the active volume of weather.
//! Wrap positions relative to the camera in f64 so rebasing cannot reset them.
use crate::{
    content::{Mesh, Vertex},
    rendering3d::{MeshDraw3D, MeshMaterial, Weather3D, WeatherPreset},
};
use glam::{DVec3, Mat4, Vec3};
use std::sync::Arc;

#[derive(Clone, Copy)]
struct Particle {
    velocity: Vec3,
    color: [f32; 4],
    width: f32,
    length: f32,
}

fn particle(preset: WeatherPreset, wind: [f32; 2]) -> Option<Particle> {
    use WeatherPreset::*;
    let (fall, width, length, color) = match preset {
        Rain => (13.0, 0.013, 0.24, [0.52, 0.73, 0.94, 0.53]),
        Thunderstorm => (18.0, 0.018, 0.32, [0.61, 0.72, 0.9, 0.68]),
        Snow => (1.2, 0.045, 0.045, [1.0, 1.0, 1.0, 0.9]),
        Hail => (21.0, 0.031, 0.064, [0.63, 0.87, 1.0, 1.0]),
        Sandstorm => (0.25, 0.026, 0.11, [0.76, 0.43, 0.13, 0.7]),
        Clear | Cloudy | Overcast | Fog | GroundMist => return None,
    };
    Some(Particle {
        velocity: Vec3::new(wind[0], -fall, wind[1]),
        width,
        length,
        color,
    })
}

struct Field {
    center: DVec3,
    right: Vec3,
    up: Vec3,
    forward: Vec3,
    time: f64,
}

impl Field {
    fn append(&self, mesh: &mut Mesh, particle: Particle, phase: DVec3) {
        let size = DVec3::splat(14.0);
        let moved = phase * size + particle.velocity.as_dvec3() * self.time;
        let delta = ((moved - self.center).rem_euclid(size) - 0.5 * size).as_vec3();
        let depth = self.forward.dot(delta);
        if !(0.4..=6.9).contains(&depth) {
            return;
        }
        let projected = particle.velocity - self.forward * particle.velocity.dot(self.forward);
        let along = projected.try_normalize().unwrap_or(self.up);
        let across = along
            .cross(self.forward)
            .try_normalize()
            .unwrap_or(self.right);
        let w = across * particle.width;
        let h = along * particle.length;
        let mut color = particle.color;
        color[3] *= ((depth - 0.4) * 2.0).min(1.0) * (6.9 - depth).min(1.0);
        let i = mesh.vertices.len() as u32;
        for offset in [-w - h, w - h, w + h, -w + h] {
            mesh.vertices.push(Vertex {
                position: (delta + offset).to_array(),
                uv: [0.0; 2],
                color,
            });
        }
        mesh.indices.extend([i, i + 1, i + 2, i, i + 2, i + 3]);
    }
}

pub(super) fn draw(
    weather: Weather3D,
    world: [[f32; 4]; 4],
    time: f64,
    origin: [f64; 3],
) -> Option<MeshDraw3D> {
    if weather.sheltered || weather.particles == 0 {
        return None;
    }
    let source = particle(weather.from.unwrap_or(weather.preset), weather.wind);
    let target = particle(weather.preset, weather.wind);
    let blend = weather.blend(time);
    if (source.is_none() || blend >= 1.0) && (target.is_none() || blend <= 0.0) {
        return None;
    }
    let camera = Mat4::from_cols_array_2d(&world);
    let position = camera.w_axis.truncate();
    let field = Field {
        center: DVec3::from_array(origin) + position.as_dvec3(),
        forward: -camera.z_axis.truncate().try_normalize()?,
        up: camera.y_axis.truncate().try_normalize()?,
        right: camera.x_axis.truncate().try_normalize()?,
        time,
    };
    let mut state = weather.seed;
    let mut random = || {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        f64::from(state) / 4294967296.0
    };
    let count = weather.particles as usize;
    let mut mesh = Mesh {
        vertices: Vec::with_capacity(count * 2),
        indices: Vec::with_capacity(count * 3),
        ..Default::default()
    };
    // Stratify a fixed particle budget between the two presets during a blend.
    for i in 0..count {
        let phase = DVec3::new(random(), random(), random());
        let kind = if (i as f32 + 0.5) < blend * count as f32 {
            target
        } else {
            source
        };
        if let Some(particle) = kind {
            field.append(&mut mesh, particle, phase);
        }
    }
    if mesh.indices.is_empty() {
        return None;
    }
    Some(MeshDraw3D {
        id: "engine.weather.particles".into(),
        mesh: Arc::new(mesh),
        texture: None,
        metallic_roughness_texture: None,
        normal_texture: None,
        model: Mat4::from_translation(position).to_cols_array_2d(),
        material: MeshMaterial {
            transparent: true,
            unlit: true,
            cast_shadows: false,
            receive_shadows: false,
            ..Default::default()
        },
        shader: None,
        lightmap: None,
    })
}
