//! Deterministic shared-ring skin fixture for deformation and motion replays.
use engine_desktop::skin_compute::GpuSkin;
use engine_project::{
    content::{Mesh, Vertex},
    simulation::skin_compute::{SkinInput, SkinOutput, SkinSource},
};
use glam::{Mat4, Vec3};
use std::sync::Arc;

const BONES: usize = 16;
pub(super) const SEED: u64 = 17;

pub(super) struct Rig {
    pub(super) mesh: Mesh,
    source: Arc<SkinSource>,
}

impl Rig {
    // A closed, segmented coil with shared edge rings and two influences per vertex.
    pub(super) fn new(side: u32) -> Self {
        let mut mesh = Mesh::default();
        let mut positions = Vec::new();
        let mut normals = Vec::new();
        let mut joints = Vec::new();
        let mut weights = Vec::new();
        let unit = 1. / side as f32;
        for ring in 0..side {
            let u = ring as f32 * unit;
            let angle = std::f32::consts::TAU * u;
            let radial = Vec3::new(angle.cos(), 0., angle.sin());
            let joint = u * BONES as f32;
            let bone = joint.floor() as u16;
            for i in 0..side {
                let v = i as f32 * unit;
                let phi = std::f32::consts::TAU * v;
                let n = radial * phi.cos() + Vec3::Y * phi.sin();
                let p = radial * 2. + n * (0.4 + 0.1 * (angle * SEED as f32).sin());
                positions.push(p);
                normals.push(n);
                joints.push([bone, (bone + 1) % BONES as u16, 0, 0]);
                weights.push([1. - joint.fract(), joint.fract(), 0., 0.]);
                mesh.vertices.push(Vertex {
                    position: p.to_array(),
                    uv: [u, v],
                    color: [1.; 4],
                });
                let next = (ring + 1) % side;
                let j = (i + 1) % side;
                let a = ring * side + i;
                let b = ring * side + j;
                let c = next * side + i;
                let d = next * side + j;
                mesh.indices.extend([a, b, c, b, d, c]);
            }
        }
        Self {
            mesh,
            source: Arc::new(SkinSource {
                positions,
                normals,
                joints,
                weights,
            }),
        }
    }

    pub(super) fn pose(&self, frame: usize, gpu: Option<&GpuSkin>) -> Result<SkinOutput, String> {
        let matrices: [Mat4; BONES] = std::array::from_fn(|i| {
            let phase = i as f32 * 0.4 + frame as f32 * 0.2;
            Mat4::from_rotation_x(phase.sin() * 0.1)
                * Mat4::from_translation(Vec3::Y * phase.cos() * 0.3)
        });
        let input = SkinInput {
            source: &self.source,
            matrices: &matrices,
        };
        if let Some(gpu) = gpu {
            let result = gpu.deform(input);
            return result.ok_or_else(|| "GPU pose unavailable".into());
        }
        let (positions, normals) = input.cpu().map_err(|error| error.to_string())?;
        Ok(SkinOutput {
            positions,
            normals,
            gpu_ns: None,
            upload_bytes: 0,
        })
    }
}
