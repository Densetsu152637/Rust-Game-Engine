//! Scenes for the bake tests. Every scene is built from quads whose second UV set fills the
//! region, so the world position of a texel follows from its row and column alone.
#![allow(dead_code)] // Every test binary uses another part.
pub mod integrator;

use engine_lightmap::{
    BakeControl, BakeInput, BakeInstance, BakeLight, BakeLightShape, BakeMaterial, BakeMesh,
    BakeOutput, BakeProgress, BakeReceiver, BakeSettings, BakeSide, Sky, bake, plan,
};
use std::num::NonZeroUsize;
use std::sync::atomic::AtomicBool;

pub const IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// A parallelogram from `corner` along `u` and `v`. Its winding normal is `u x v`. Both UV sets
/// run from 0 to 1 along `u` and `v`.
#[derive(Clone, Copy)]
pub struct Quad {
    pub corner: [f32; 3],
    pub u: [f32; 3],
    pub v: [f32; 3],
}

impl Quad {
    /// The same surface with the opposite winding and the same UVs.
    pub fn flipped(self) -> BakeMesh {
        let mut mesh = self.mesh();
        mesh.indices = vec![0, 2, 1, 0, 3, 2];
        mesh
    }

    pub fn mesh(self) -> BakeMesh {
        let at = |u: f32, v: f32| {
            [0, 1, 2].map(|axis| self.corner[axis] + self.u[axis] * u + self.v[axis] * v)
        };
        let corners = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        BakeMesh {
            positions: corners.map(|[u, v]| at(u, v)).to_vec(),
            normals: Vec::new(),
            uv: corners.to_vec(),
            uv2: corners.to_vec(),
            colors: vec![[1.0; 3]; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }

    /// The world position of the centre of a texel in a region of `edge` texels.
    pub fn texel(self, edge: usize, column: usize, row: usize) -> [f64; 3] {
        let [u, v] = [column, row].map(|index| (index as f64 + 0.5) / edge as f64);
        [0, 1, 2].map(|axis| {
            f64::from(self.corner[axis]) + f64::from(self.u[axis]) * u + f64::from(self.v[axis]) * v
        })
    }
}

/// A horizontal quad seen from above, over the given x and z ranges.
pub fn floor([left, right]: [f32; 2], [back, front]: [f32; 2], y: f32) -> Quad {
    // z x x points up, so v runs along x here.
    Quad {
        corner: [left, y, back],
        u: [0.0, 0.0, front - back],
        v: [right - left, 0.0, 0.0],
    }
}

/// A closed box with 6 faces of 4 vertices each and no second UV set.
pub fn cuboid(min: [f32; 3], max: [f32; 3], outward: bool) -> BakeMesh {
    let size = [0, 1, 2].map(|axis| max[axis] - min[axis]);
    let mut mesh = BakeMesh {
        positions: Vec::new(),
        normals: Vec::new(),
        uv: Vec::new(),
        uv2: Vec::new(),
        colors: Vec::new(),
        indices: Vec::new(),
    };
    for axis in 0..3 {
        for end in [min, max] {
            let mut corner = min;
            corner[axis] = end[axis];
            let edge = |axis: usize| {
                let mut edge = [0.0; 3];
                edge[axis] = size[axis];
                edge
            };
            let quad = Quad {
                corner,
                u: edge((axis + 1) % 3),
                v: edge((axis + 2) % 3),
            };
            // `u x v` points along the positive axis: out of the far face, into the near one.
            let face = if (end == max) == outward {
                quad.mesh()
            } else {
                quad.flipped()
            };
            let first = mesh.positions.len() as u32;
            mesh.positions.extend(face.positions);
            mesh.uv.extend(face.uv);
            mesh.colors.extend(face.colors);
            mesh.indices
                .extend(face.indices.iter().map(|index| first + index));
        }
    }
    mesh
}

pub fn matte(tint: [f32; 3]) -> BakeMaterial {
    BakeMaterial {
        tint,
        base_color: None,
        metallic: 0.0,
        metallic_roughness: None,
        unlit: false,
        cast_shadows: true,
    }
}

pub fn unlit(tint: [f32; 3]) -> BakeMaterial {
    BakeMaterial {
        unlit: true,
        ..matte(tint)
    }
}

pub fn empty(sky: Sky) -> BakeInput {
    BakeInput {
        meshes: Vec::new(),
        textures: Vec::new(),
        instances: Vec::new(),
        lights: Vec::new(),
        sky,
    }
}

/// Adds a mesh with an instance that receives no light, and returns the index of the instance.
pub fn add(input: &mut BakeInput, entity: &str, mesh: BakeMesh, material: BakeMaterial) -> usize {
    input.meshes.push(mesh);
    input.instances.push(BakeInstance {
        entity: entity.to_owned(),
        mesh: input.meshes.len() - 1,
        world_from_local: IDENTITY,
        material,
        receiver: None,
    });
    input.instances.len() - 1
}

/// Makes an instance a receiver whose region has `edge` texels at one texel per metre.
/// `area` is the world area of the mesh, whose second UV set must fill the region.
pub fn receive(input: &mut BakeInput, instance: usize, edge: usize, area: f32, side: BakeSide) {
    input.instances[instance].receiver = Some(BakeReceiver {
        density: (edge as f32 - 0.5) / area.sqrt(),
        side,
        seed: 0x9E37_79B9_7F4A_7C15_u64.wrapping_mul(instance as u64 + 1),
    });
}

pub fn light(shape: BakeLightShape, intensity: [f32; 3]) -> BakeLight {
    BakeLight {
        entity: "light".to_owned(),
        intensity,
        shape,
        direct: false,
        casts_shadows: true,
    }
}

/// Without the denoiser, so that the tests see what the tracer computes.
pub fn settings(samples: u32, bounces: u32) -> BakeSettings {
    BakeSettings {
        texels_per_metre: 1.0,
        samples,
        bounces,
        denoise: false,
        ..BakeSettings::default()
    }
}

pub fn try_bake(
    input: &BakeInput,
    settings: &BakeSettings,
    threads: usize,
    cancel: &AtomicBool,
    progress: &(dyn Fn(BakeProgress) + Sync),
) -> engine_lightmap::Result<BakeOutput> {
    let plan = plan(input, settings, u64::MAX)?;
    let control = BakeControl {
        threads: NonZeroUsize::new(threads).unwrap(),
        cancel,
        progress,
    };
    bake(input, settings, &plan, &control)
}

pub fn baked(input: &BakeInput, settings: &BakeSettings) -> BakeOutput {
    let threads = std::thread::available_parallelism().map_or(1, NonZeroUsize::get);
    let cancel = AtomicBool::new(false);
    try_bake(input, settings, threads.min(16), &cancel, &|_| {}).unwrap()
}

/// The light in the region of an instance: the edge of the region, and its texels row by row.
pub fn region(output: &BakeOutput, instance: usize) -> (usize, Vec<[f64; 3]>) {
    let region = output
        .regions
        .iter()
        .find(|region| region.instance == instance)
        .unwrap();
    let map = &output.maps[region.lightmap];
    let [column, row, edge] =
        [region.origin[0], region.origin[1], region.size[0]].map(|value| value as usize);
    assert_eq!(region.size[0], region.size[1]);
    let width = map.size[0] as usize;
    let rows = (row..row + edge).flat_map(|row| &map.pixels[row * width + column..][..edge]);
    (edge, rows.map(|texel| texel.map(f64::from)).collect())
}

/// The irradiance at a point of the plane y = 0, whose normal is up, from a rectangle of
/// radiance 1 at `height`, over pi. This is the form factor from a small patch to a parallel
/// rectangle.
///
/// For a patch below one corner of a rectangle of the sizes `a` and `b` at the height `h`, with
/// `X = a / h` and `Y = b / h`, integrating `cos cos' / (pi r^2) = h^2 / (pi r^4)` over the area
/// gives `1 / (2 pi) * (X / A * atan(Y / A) + Y / B * atan(X / B))`, `A = sqrt(1 + X^2)`,
/// `B = sqrt(1 + Y^2)`. It is odd in `a` and in `b`, so any rectangle is a signed sum of the four
/// that reach from the foot of the patch to its corners.
pub fn form_factor([x, z]: [f64; 2], xs: [f64; 2], zs: [f64; 2], height: f64) -> f64 {
    let from_corner = |a: f64, b: f64| {
        let (x, y) = (a / height, b / height);
        let (a, b) = ((1.0 + x * x).sqrt(), (1.0 + y * y).sqrt());
        (x / a * (y / a).atan() + y / b * (x / b).atan()) / std::f64::consts::TAU
    };
    let across = |b: f64| from_corner(xs[1] - x, b) - from_corner(xs[0] - x, b);
    across(zs[1] - z) - across(zs[0] - z)
}
