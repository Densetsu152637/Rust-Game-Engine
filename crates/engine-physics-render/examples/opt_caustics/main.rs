//! Headless replay of a tiled pool under an overhead light.

mod pool;
#[path = "../opt_fluid_surface/timer.rs"]
mod timer;

use engine_physics_render::caustics::{Caustics, Mode};
use engine_render_pipeline::{BoxResult, GpuContext};
use engine_render_wgpu::{DeviceFeatureRequest, WgpuOptions, read_texture_rgba};
use engine_replay::{Conditions, Sample, Variant, compare};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::time::Instant;
use timer::Timer;

struct Run<'a> {
    gpu: &'a GpuContext,
    side: u32,
    tiles: Vec<u8>,
    floor: wgpu::Texture,
    normal: wgpu::Texture,
    effect: Option<Caustics>,
    timer: Option<Timer>,
    mode: Option<Mode>,
}

impl<'a> Run<'a> {
    fn new(gpu: &'a GpuContext, side: u32, mode: Option<Mode>) -> BoxResult<Self> {
        let tiles = pool::tiles(side);
        let floor = pool::image(gpu, side);
        pool::upload(gpu, &floor, &tiles);
        let effect = mode
            .map(|m| Caustics::new(&gpu.device, &floor, m))
            .transpose()?;
        Ok(Self {
            gpu,
            side,
            tiles,
            floor,
            normal: pool::image(gpu, side),
            effect,
            timer: mode.and_then(|_| Timer::new(gpu)),
            mode,
        })
    }

    fn step(&self, frame: usize) -> BoxResult<(Sample, Vec<u8>)> {
        let start = Instant::now();
        let normals = pool::normals(self.side, frame);
        let extraction_ns = u64::try_from(start.elapsed().as_nanos()).ok();
        let start = Instant::now();
        pool::upload(self.gpu, &self.normal, &normals);
        let target = if let Some(pass) = &self.effect {
            let device = &self.gpu.device;
            let mut encoder = device.create_command_encoder(&Default::default());
            let queries = self.timer.as_ref().map(|timer| &timer.queries);
            let mode = pass.encode(device, &mut encoder, Some(&self.normal), queries)?;
            assert_eq!(Some(mode), self.mode);
            self.gpu.queue.submit([encoder.finish()]);
            pass.output()
        } else {
            &self.floor
        };
        let encoding_ns = u64::try_from(start.elapsed().as_nanos()).ok();
        let gpu_ns = self.timer.as_ref().map(|t| t.read(self.gpu)).transpose()?;
        let pixels = read_texture_rgba(self.gpu, target, self.side, self.side)?;
        self.gpu.check_errors()?;
        validate(&self.tiles, &normals, &pixels, self.mode);
        let mut hash = DefaultHasher::new();
        self.tiles.hash(&mut hash);
        normals.hash(&mut hash);
        let area = u64::from(self.side).pow(2);
        let (work, bytes) = match self.mode {
            Some(Mode::Full) => (2 * area, 8 * area),
            Some(Mode::Half) => (area + area / 4, 5 * area),
            Some(Mode::Projected) => (area, 4 * area + 4),
            None => (0, 0),
        };
        let sample = Sample {
            state: hash.finish(),
            extraction_ns,
            encoding_ns,
            gpu_ns,
            gpu_bytes: Some(bytes),
            work: Some(work),
            upload_bytes: Some(area * 4),
            ..Sample::default()
        };
        Ok((sample, pixels))
    }
}

fn validate(tiles: &[u8], normals: &[u8], pixels: &[u8], mode: Option<Mode>) {
    assert_eq!(tiles.len(), pixels.len());
    let mut lit = 0;
    for i in (0..pixels.len()).step_by(4) {
        assert_eq!(pixels[i + 3], tiles[i + 3]);
        if mode.is_none() || tiles[i + 3] == 0 || normals[i + 3] == 0 {
            assert_eq!(pixels[i..i + 3], tiles[i..i + 3]);
        } else {
            for channel in i..i + 3 {
                assert!(pixels[channel] >= tiles[channel]);
                assert!(pixels[channel] <= tiles[channel] / 2 + tiles[channel]);
            }
            lit += usize::from(pixels[i] > tiles[i]);
        }
    }
    assert_eq!(lit > 0, mode.is_some());
}

fn image_error(gpu: &GpuContext, side: u32, mode: Option<Mode>, frames: usize) -> BoxResult<f64> {
    let reference = Run::new(gpu, side, Some(Mode::Full))?;
    let candidate = Run::new(gpu, side, mode)?;
    let mut worst = 0.0_f64;
    for frame in 0..frames {
        let (_, expected) = reference.step(frame)?;
        let (_, actual) = candidate.step(frame)?;
        let error: u64 = expected
            .iter()
            .zip(actual)
            .map(|(a, b)| u64::from(a.abs_diff(b)))
            .sum();
        worst = worst.max(error as f64 / (3.0 * f64::from(side).powi(2)));
    }
    Ok(worst)
}

fn main() -> BoxResult<()> {
    let full = std::env::args().any(|arg| arg == "--full");
    let (side, frames) = if full { (1024, 60) } else { (128, 3) };
    let mut options = WgpuOptions::default();
    let timing = DeviceFeatureRequest::new("caustics").prefer(wgpu::Features::TIMESTAMP_QUERY);
    options.requirements.request(timing)?;
    let gpu = GpuContext::headless_with_options(&options)?;
    let info = gpu.adapter.get_info();
    let mut reports = Vec::new();
    for mode in [Some(Mode::Half), Some(Mode::Projected), None] {
        let error = image_error(&gpu, side, mode, frames)?;
        let workload = format!("pool Full vs {mode:?}");
        let mut conditions = Conditions::new(&workload, pool::SEED, [side; 2], "overhead");
        conditions.device = Some(info.name.clone());
        conditions.driver = Some(format!("{} {}", info.driver, info.driver_info));
        let report = compare(conditions, frames, |variant| {
            let selected = match variant {
                Variant::Baseline => Some(Mode::Full),
                Variant::Candidate => mode,
            };
            let run = Run::new(&gpu, side, selected).expect("create pool");
            move |frame| run.step(frame).expect("render pool").0
        })?;
        reports.push(serde_json::json!({"worst_rgb_mae": error, "replay": report}));
    }
    println!("{}", serde_json::to_string(&reports)?);
    Ok(())
}

#[cfg(test)]
mod tests;
