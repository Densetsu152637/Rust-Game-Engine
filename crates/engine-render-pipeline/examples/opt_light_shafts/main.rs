//! Headless GPU comparison. Smoke renders six frames per run, --full renders 120.

mod quality;
mod scene;
mod timer;

use engine_render_pipeline::fog::{FroxelSettings, ShaftBudget};
use engine_render_pipeline::{BoxResult, MAX_LIGHTS};
use engine_replay::{Conditions, Sample, Variant, compare};
use scene::{SEED, Scene};
use std::cell::RefCell;

fn measure(scene: &mut Scene, step: usize, budget: Option<ShaftBudget>) -> BoxResult<Sample> {
    let image = scene.draw(step, budget)?;
    let gpu_ns = match &scene.timer {
        Some(timer) => timer.read(&scene.gpu)?,
        None => None,
    };
    let full = FroxelSettings::default();
    let grid = budget.map_or(full.grid, |cap| cap.grid(full, scene.size));
    Ok(Sample {
        state: quality::signature(&image)?,
        gpu_ns,
        work: Some(grid.into_iter().map(u64::from).product()),
        ..Default::default()
    })
}

fn replay(scene: &mut Scene, frames: usize, budget: ShaftBudget) -> BoxResult<()> {
    let quality = quality::check(scene, budget)?;
    let info = scene.gpu.adapter.get_info();
    let grid = budget.grid(FroxelSettings::default(), scene.size);
    let lights = budget.local_lights;
    let label = format!("froxel pass, full vs {grid:?} with local cap {lights}");
    let mut conditions = Conditions::new(&label, SEED, scene.size, "shutter, cut +3m, reopen");
    conditions.device = Some(info.name);
    conditions.driver = Some(format!("{} {}", info.driver, info.driver_info));

    let rig = RefCell::new(scene);
    let failure = RefCell::new(None);
    let result = compare(conditions, frames, |variant| {
        rig.borrow_mut().reset();
        let mode = (variant == Variant::Candidate).then_some(budget);
        let (rig, failure) = (&rig, &failure);
        move |index| {
            if failure.borrow().is_some() {
                return Sample::default();
            }
            measure(&mut rig.borrow_mut(), index % 6, mode).unwrap_or_else(|error| {
                failure.replace(Some(error));
                Sample::default()
            })
        }
    });
    if let Some(error) = failure.into_inner() {
        return Err(error);
    }
    let report = result?.json()?;
    println!(
        "{{\"max_rgb_error\":{},\"max_edge_error\":{},\"cut_residual\":{},\"report\":{}}}",
        quality.rgb_error, quality.edge_error, quality.cut_residual, report
    );
    Ok(())
}

fn main() -> BoxResult<()> {
    let full = std::env::args().any(|arg| arg == "--full");
    let size = if full { [1920, 1080] } else { [320, 180] };
    let mut scene = Scene::new(size)?;
    if scene.timer.is_none() {
        eprintln!("TIMESTAMP_QUERY unavailable, GPU samples will be null");
    }
    let coarse = ShaftBudget {
        tile_pixels: if full { 24 } else { 4 },
        slices: 32,
        local_lights: MAX_LIGHTS as u32,
    };
    let limited = ShaftBudget {
        tile_pixels: 1,
        slices: 64,
        local_lights: 2,
    };
    let both = ShaftBudget {
        local_lights: 2,
        ..coarse
    };
    for budget in [coarse, limited, both] {
        replay(&mut scene, if full { 120 } else { 6 }, budget)?;
    }
    Ok(())
}

#[test]
#[ignore = "requires a headless wgpu adapter"]
fn crossed_shafts_survive_cuts_and_depth_occlusion() -> BoxResult<()> {
    let mut scene = Scene::new([320, 180])?;
    for clusters in [true, false] {
        scene.clusters = clusters;
        let budget = ShaftBudget {
            tile_pixels: 4,
            slices: 32,
            local_lights: 2,
        };
        quality::check(&mut scene, budget)?;
        let sun_only = ShaftBudget {
            local_lights: 0,
            ..budget
        };
        assert_eq!(quality::signature(&scene.draw(0, Some(sun_only))?)?, 2);
        let red_only = ShaftBudget {
            local_lights: 1,
            ..budget
        };
        assert_eq!(quality::signature(&scene.draw(0, Some(red_only))?)?, 3);
        assert_eq!(quality::signature(&scene.draw(0, None)?)?, 7);
    }
    Ok(())
}
