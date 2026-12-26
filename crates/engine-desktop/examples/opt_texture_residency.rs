//! Offscreen material replay. Pass --full for eight 4096-square textures.

#[path = "opt_texture_residency/markings.rs"]
mod markings;
#[path = "opt_texture_residency/scene.rs"]
mod scene;

use anyhow::{Context, Result, ensure};
use engine_desktop::{
    GpuContext, GpuRenderer, OffscreenTarget, RenderLimits, TextureResidencyStats,
};
use engine_project::rendering3d::{CameraInstance3D, SceneRenderFrame};
use engine_replay::{Conditions, Sample, Variant, compare};
use glam::{Mat4, Vec3};
use serde::Serialize;
use std::cell::RefCell;
use std::hash::{DefaultHasher, Hash, Hasher};

const REGIONS: u8 = 8;
const BUDGET: usize = 128 << 20;
const VISIT: usize = 14;

#[derive(Serialize)]
struct Observation {
    region: u8,
    selected_mip: u32,
    sharp_sources: usize,
    retiring_bytes: usize,
    horizontal_red_difference: u64,
}

struct Replay {
    renderer: GpuRenderer,
    target: OffscreenTarget,
    frame: SceneRenderFrame,
    edge: u32,
}

impl Replay {
    fn new(gpu: GpuContext, frame: SceneRenderFrame, edge: u32, variant: Variant) -> Result<Self> {
        let [width, height] = frame.sprites.camera.logical_size;
        let target = OffscreenTarget::new(&gpu, width, height)?;
        let mut renderer = GpuRenderer::new(gpu, target.info, RenderLimits::default())?;
        if variant == Variant::Candidate {
            renderer.enable_texture_streaming(BUDGET, transfer(edge))?;
        }
        Ok(Self {
            renderer,
            target,
            frame,
            edge,
        })
    }

    fn step(&mut self, index: usize) -> Result<(Sample, Observation)> {
        let region = ((index / VISIT) % usize::from(REGIONS)) as u8;
        let phase = index % VISIT;
        let distance = match phase {
            0 | 12 | 13 => 20.,
            1 | 11 => 3.,
            _ => 0.45,
        };
        let position = Vec3::new(scene::center(region), 0., distance);
        self.frame.camera3d = Some(CameraInstance3D {
            camera: Default::default(),
            world: Mat4::from_translation(position).to_cols_array_2d(),
        });
        let draws = self
            .renderer
            .render_scene(&self.frame, &self.target.view, None)?;
        let pixels = self.target.read_rgba(&self.renderer.gpu)?;
        let stats = self.counters(draws.texture_uploads, phase)?;
        let source = self.frame.meshes[usize::from(region)]
            .texture
            .as_ref()
            .context("missing panel source")?;
        let selected_mip = self
            .renderer
            .material_mip(source)
            .context("focused panel lacks a texture binding")?;
        let mut hasher = DefaultHasher::new();
        (region, phase).hash(&mut hasher);
        let contrast = contrast(&pixels, self.target.info.width as usize);
        // Only settled close-ups should be pixel-identical to eager loading.
        if phase == 10 {
            ensure!(selected_mip == 0, "focused panel still coarse");
            ensure!(contrast > 0, "empty close-up");
            pixels.hash(&mut hasher);
        }
        let sample = Sample {
            state: hasher.finish(),
            gpu_bytes: Some(stats.committed_bytes as u64),
            upload_bytes: Some(stats.uploaded_bytes as u64),
            allocations: Some(stats.allocations as u64),
            work: Some(draws.draws as u64),
            ..Sample::default()
        };
        let observation = Observation {
            region,
            selected_mip,
            sharp_sources: stats.sharp,
            retiring_bytes: stats.retiring_bytes,
            horizontal_red_difference: contrast,
        };
        Ok((sample, observation))
    }

    fn counters(&self, uploads: usize, phase: usize) -> Result<TextureResidencyStats> {
        let Some(stats) = self.renderer.texture_residency() else {
            let bytes = base_bytes(self.edge);
            return Ok(TextureResidencyStats {
                committed_bytes: bytes * usize::from(REGIONS),
                uploaded_bytes: bytes * uploads,
                allocations: uploads,
                sharp: usize::from(REGIONS),
                ..Default::default()
            });
        };
        ensure!(stats.committed_bytes <= BUDGET, "residency exceeded");
        ensure!(
            stats.uploaded_bytes <= transfer(self.edge),
            "upload exceeded"
        );
        ensure!(stats.sharp + stats.coarse == usize::from(REGIONS));
        if phase == 10 {
            ensure!(stats.sharp == 1, "close-up never resolved");
        }
        if phase == 13 {
            ensure!(stats.sharp == 0 && stats.retiring_bytes == 0);
            ensure!(stats.committed_bytes == usize::from(REGIONS) * 128 * 128 * 4);
        }
        Ok(stats)
    }
}

fn base_bytes(edge: u32) -> usize {
    edge as usize * edge as usize * 4
}

fn transfer(edge: u32) -> usize {
    (base_bytes(edge) / 8).max(usize::from(REGIONS) * 128 * 128 * 4)
}

fn contrast(pixels: &[u8], width: usize) -> u64 {
    pixels
        .chunks_exact(width * 4)
        .map(|row| {
            row.iter()
                .step_by(4)
                .zip(row.iter().skip(4).step_by(4))
                .map(|(&a, &b)| u64::from(a.abs_diff(b)))
                .sum::<u64>()
        })
        .sum()
}

fn replay(edge: u32, visits: usize) -> Result<serde_json::Value> {
    let gpu = pollster::block_on(GpuContext::headless())?;
    let info = gpu.adapter.get_info();
    let resolution = [256, 256];
    let mut conditions = Conditions::new(
        "eight RGBA8 panels, eager vs streaming",
        17,
        resolution,
        "approach, hold, retreat, repeat",
    );
    conditions.device = Some(format!("{} {:?}", info.name, info.backend));
    conditions.driver = Some(format!("{} {}", info.driver, info.driver_info));
    let frame = scene::panels(edge, resolution);
    let observations = RefCell::new(Vec::new());
    let failure = RefCell::new(None);
    let frames = visits * VISIT;
    let result = compare(conditions, frames, |variant| {
        let mut run = Replay::new(gpu.clone(), frame.clone(), edge, variant);
        let observations = &observations;
        let failure = &failure;
        let mut trace = Vec::with_capacity(frames);
        move |index| {
            if failure.borrow().is_some() {
                return Sample::default();
            }
            let step = match &mut run {
                Ok(replay) => replay.step(index),
                Err(error) => Err(anyhow::anyhow!("{error:#}")),
            };
            match step {
                Ok((sample, point)) => {
                    trace.push(point);
                    if index + 1 == frames {
                        observations.borrow_mut().push(std::mem::take(&mut trace));
                    }
                    sample
                }
                Err(error) => {
                    failure.replace(Some(error));
                    Sample::default()
                }
            }
        }
    });
    if let Some(error) = failure.into_inner() {
        return Err(error);
    }
    let report = result.map_err(anyhow::Error::msg)?;
    let traces = observations.into_inner();
    Ok(serde_json::json!({
        "base_bytes": base_bytes(edge) * usize::from(REGIONS),
        "source_edge": edge,
        "budget": BUDGET,
        "upload_budget": transfer(edge),
        "measurements": report,
        "observations": &traces[2..],
    }))
}

fn main() -> Result<()> {
    let full = std::env::args().any(|arg| arg == "--full");
    let report = if full {
        replay(4096, 16)
    } else {
        replay(512, 1)
    }?;
    println!("{report}");
    Ok(())
}

#[test]
fn distinct_markings_and_independent_edge_metric() {
    use std::collections::HashSet;
    let colors: HashSet<_> = (0..REGIONS).map(|id| markings::texel(id, 0, 0)).collect();
    assert_eq!(colors.len(), 8);
    assert_eq!(contrast(&[0, 0, 0, 0, 42, 10, 10, 10], 2), 42);
}

#[test]
#[ignore = "requires a native GPU adapter"]
fn streamed_close_up_matches_eager_pixels_after_return() -> Result<()> {
    replay(512, 9)?;
    Ok(())
}
