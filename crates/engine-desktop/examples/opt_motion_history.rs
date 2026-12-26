//! CPU reprojection replay using the same pose history as the mesh prepass.
#[path = "opt_gpu_skin/rig.rs"]
mod rig;

use engine_desktop::pixel_motion;
use engine_desktop::render_pipeline::motion_history::{MotionKey, PoseHistory};
use engine_replay::{Conditions, Sample, Variant, compare};
use glam::{Mat4, Vec2, Vec3};
use rig::{Rig, SEED};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;

const SIZE: [u32; 2] = [1920, 1080];

struct Replay {
    poses: Vec<Vec<Vec3>>,
    indices: Vec<u32>,
    camera: Mat4,
}

impl Replay {
    fn new(side: u32, frames: usize) -> Result<Self, String> {
        let rig = Rig::new(side);
        let poses = (0..frames)
            .map(|frame| rig.pose(frame * 2, None).map(|pose| pose.positions))
            .collect::<Result<_, _>>()?;
        let projection = glam::camera::rh::proj::directx::perspective(1., 16. / 9., 0.1, 50.);
        Ok(Self {
            poses,
            indices: rig.mesh.indices,
            camera: projection * Mat4::from_translation(Vec3::NEG_Z * 7.),
        })
    }

    fn screen(&self, point: Vec3) -> Vec2 {
        let ndc = self.camera.project_point3(point);
        Vec2::new(ndc.x * 960., -ndc.y * 540.)
    }

    fn measure(
        &self,
        history: &mut PoseHistory<usize>,
        variant: Variant,
        frame: usize,
    ) -> (Sample, f64) {
        let current = &self.poses[frame];
        let start = Instant::now();
        let tracked = variant == Variant::Candidate;
        let prior = if tracked {
            let key = MotionKey::new(1, 0, 0, current.len(), &self.indices);
            let previous = history.stage("coil", key, frame).copied();
            history.commit();
            previous.unwrap_or(frame)
        } else {
            frame
        };
        let elapsed = start.elapsed();
        let mut digest = DefaultHasher::new();
        let mut error = 0.;
        let truth = &self.poses[frame.saturating_sub(1)];
        let samples = current.iter().zip(&self.poses[prior]).zip(truth);
        for ((&point, &previous), &expected) in samples {
            let now = self.camera * point.extend(1.);
            let old = self.camera * previous.extend(1.);
            let delta = Vec2::from(pixel_motion(now, old, SIZE));
            let residual = self.screen(point) + delta - self.screen(expected);
            error += f64::from(residual.length_squared());
            point.to_array().map(f32::to_bits).hash(&mut digest);
        }
        let sample = Sample {
            state: digest.finish(),
            extraction_ns: u64::try_from(elapsed.as_nanos()).ok(),
            work: Some(current.len() as u64),
            allocations: Some(u64::from(tracked)),
            ..Sample::default()
        };
        (sample, (error / current.len() as f64).sqrt())
    }

    fn errors(&self, variant: Variant) -> Vec<f64> {
        let mut history = PoseHistory::default();
        (0..self.poses.len())
            .map(|i| self.measure(&mut history, variant, i).1)
            .collect()
    }
}

fn main() -> Result<(), String> {
    let full = std::env::args().any(|arg| arg == "--full");
    let (side, frames) = if full { (1000, 30) } else { (31, 6) };
    let scene = Replay::new(side, frames)?;
    let rigid = scene.errors(Variant::Baseline);
    let tracked = scene.errors(Variant::Candidate);
    if !tracked.iter().all(|&e| e < 0.001) || !rigid[1..].iter().all(|&e| e > 0.001) {
        return Err("unexpected reprojection error".into());
    }
    let name = format!("motion history, {side}x{side} coil, every second pose");
    let mut conditions = Conditions::new(&name, SEED, SIZE, "fixed perspective");
    conditions.device = std::env::var("REPLAY_CPU").ok();
    let report = compare(conditions, frames, |variant| {
        let mut history = PoseHistory::default();
        let scene = &scene;
        let expected = if variant == Variant::Baseline {
            &rigid
        } else {
            &tracked
        };
        move |frame| {
            let (sample, error) = scene.measure(&mut history, variant, frame);
            assert_eq!(error, expected[frame]);
            sample
        }
    })?;
    let data = serde_json::json!({
        "rigid_rms_pixels": rigid,
        "tracked_rms_pixels": tracked,
        "timings": report,
    });
    println!("{data}");
    Ok(())
}
