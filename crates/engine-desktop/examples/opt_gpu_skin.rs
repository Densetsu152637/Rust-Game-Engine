//! Compare uncached CPU skinning with cached CPU or explicit GPU skinning.
use engine_desktop::{DeviceFeatureRequest, GpuContext, WgpuOptions, skin_compute::GpuSkin};
use engine_project::{
    content::{Mesh, Vertex},
    simulation::skin_compute::{PoseCache, SkinInput, SkinOutput, SkinSource},
};
use engine_replay::{Conditions, Sample, Variant, compare};
use glam::{Mat4, Vec3};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::Instant;

const BONES: usize = 16;
const SEED: u64 = 17;

struct Rig {
    mesh: Mesh,
    source: Arc<SkinSource>,
}

impl Rig {
    // A closed, segmented coil with shared edge rings and two influences per vertex.
    fn new(side: u32) -> Self {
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

    fn pose(&self, frame: usize, gpu: Option<&GpuSkin>) -> Result<SkinOutput, String> {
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

fn digest(pose: &SkinOutput) -> u64 {
    let mut hasher = DefaultHasher::new();
    for v in pose.positions.iter().chain(&pose.normals) {
        v.to_array().map(f32::to_bits).hash(&mut hasher);
    }
    hasher.finish()
}

// Establish the accepted exact digest for each backend outside the measured runs.
fn validate(rig: &Rig, gpu: Option<&GpuSkin>, frame: usize) -> Result<[u64; 2], String> {
    let cpu = rig.pose(frame, None)?;
    let expected = digest(&cpu);
    let Some(gpu) = gpu else {
        return Ok([expected; 2]);
    };
    let actual = rig.pose(frame, Some(gpu))?;
    let reference = cpu.positions.iter().chain(&cpu.normals);
    let candidate = actual.positions.iter().chain(&actual.normals);
    let mut pairs = reference.zip(candidate);
    if !pairs.all(|(a, b)| a.abs_diff_eq(*b, 0.00002)) {
        return Err(format!("pose mismatch on frame {frame}"));
    }
    Ok([expected, digest(&actual)])
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let (side, frames) = if full { (1000, 30) } else { (31, 6) };
    let gpu_requested = std::env::args().any(|arg| arg == "--gpu");
    let name = format!("skin coil {side}x{side}, topology cache, gpu={gpu_requested}");
    let mut conditions = Conditions::new(&name, SEED, [0; 2], "headless");
    let gpu = if gpu_requested {
        let mut options = WgpuOptions::default();
        let request = DeviceFeatureRequest::new("skin").prefer(wgpu::Features::TIMESTAMP_QUERY);
        options
            .requirements
            .request(request)
            .map_err(|e| e.to_string())?;
        let device = GpuContext::headless_with_options(&options).map_err(|e| e.to_string())?;
        let info = device.adapter.get_info();
        conditions.device = Some(info.name);
        conditions.driver = Some(format!("{} {}", info.driver, info.driver_info));
        Some(GpuSkin::new(&device)?)
    } else {
        conditions.device = std::env::var("REPLAY_CPU").ok();
        None
    };
    let rig = Rig::new(side);
    let gpu = gpu.as_ref();
    let accepted = (0..frames)
        .map(|frame| validate(&rig, gpu, frame))
        .collect::<Result<Vec<_>, _>>()?;
    drop(rig);
    let failure = std::cell::OnceCell::new();
    let result = compare(conditions, frames, |variant| {
        let mut cache = PoseCache::default();
        // Include a cold source upload once per run, even after validation.
        let rig = Rig::new(side);
        let accepted = &accepted;
        let candidate = variant == Variant::Candidate;
        let backend = if candidate { gpu } else { None };
        let failure = &failure;
        move |frame| {
            let mut measure = || -> Result<Sample, String> {
                if !candidate {
                    cache = PoseCache::default();
                }
                let start = Instant::now();
                let mut allocations = 0;
                let pose = rig.pose(frame, backend)?;
                let mesh = cache
                    .update(&pose.positions, &pose.normals, || {
                        allocations += 1;
                        rig.mesh.clone()
                    })
                    .map_err(|error| error.to_string())?;
                let elapsed = start.elapsed();
                std::hint::black_box(mesh);
                let [reference, accelerated] = accepted[frame];
                let expected = if candidate { accelerated } else { reference };
                if digest(&pose) != expected {
                    return Err(format!("unexpected digest at frame {frame}"));
                }
                Ok(Sample {
                    state: reference,
                    simulation_ns: u64::try_from(elapsed.as_nanos()).ok(),
                    gpu_ns: pose.gpu_ns,
                    allocations: Some(allocations),
                    upload_bytes: Some(pose.upload_bytes),
                    work: Some(pose.positions.len() as u64),
                    ..Sample::default()
                })
            };
            measure().unwrap_or_else(|error| {
                let _ = failure.set(error);
                Sample::default()
            })
        }
    });
    if let Some(error) = failure.into_inner() {
        return Err(error);
    }
    println!("{}", result?.json().map_err(|error| error.to_string())?);
    Ok(())
}
