//! The water service of `engine-project-world`, re-exported by name, and the headless water
//! query for tools. [`sample_scene`] loads a project's active scene into a headless [`Runtime`],
//! advances it a bounded number of ticks (no native scripts are registered, so no game code
//! runs) and samples the water.
use crate::{Error, InputSnapshot, Project, Result, Runtime};
use engine_project_world::world::water::sample_world;

pub use engine_project_world::world::water::{
    BUOYANCY, BuoyancyComponent, BuoyancyStatus, MAX_BUOYANCY_POINTS, MAX_BUOYANT_BODIES,
    MAX_WATER_BODIES, SampleReport, SampledBody, SampledFog, SampledPoint, UnderwaterView,
    WATER_BODY, WaterBodyComponent, WaterClock, WaterGpuRenderer, WaterKind, WaterMesh, WaterQuery,
    WaterRenderItem, WaterRenderMode, WaterRenderSet, WaterShoreline, WaterStatus, Waters,
    WaveModel, WaveSettings, buoyancy_status, component_descriptors, failure, grid_point, install,
    post_transforms, pre_simulation, register_components, status, step_water, surface,
    underwater_at, update_water_render, validate_scene, water_at, water_at_filtered,
};

/// Most points one [`sample_scene`] call samples.
pub const MAX_SAMPLE_POINTS: usize = 256;
/// Most ticks one [`sample_scene`] call simulates.
pub const MAX_SAMPLE_TICKS: u32 = 3600;

fn invalid(message: impl Into<String>) -> Error {
    Error::new("water.query.invalid", message)
}

/// Loads `project`'s active scene, runs `ticks` (1..=3600) ticks of `dt` seconds, then reports
/// every water body and the water at each world point (optionally only body `water`).
///
/// # Errors
///
/// `water.query.invalid` for `ticks`, `dt` or `points` out of range or an unknown `water` body, an
/// I/O error for the temporary user data directory, and the errors of [`Runtime::new`],
/// [`Runtime::start`], [`Runtime::tick`] and [`Runtime::stop`].
pub fn sample_scene(
    project: Project,
    ticks: u32,
    dt: f32,
    points: &[[f32; 3]],
    water: Option<&str>,
) -> Result<SampleReport> {
    if !(1..=MAX_SAMPLE_TICKS).contains(&ticks) {
        return Err(invalid("ticks must be 1..=3600"));
    }
    if !dt.is_finite() || !(0.0001..=0.1).contains(&dt) {
        return Err(invalid("dt must be 0.0001..=0.1 seconds"));
    }
    if points.len() > MAX_SAMPLE_POINTS || points.iter().flatten().any(|v| !v.is_finite()) {
        return Err(invalid("points: at most 256 finite [x, y, z] positions"));
    }
    let mut runtime = Runtime::new(project)?;
    let data = tempfile::tempdir()?;
    runtime.set_user_data_root(data.path().to_owned())?;
    runtime.start()?;
    let result = (|| -> Result<SampleReport> {
        for _ in 0..ticks {
            runtime.tick(dt, InputSnapshot::default())?;
        }
        sample_world(runtime.app().world(), ticks, points, water)
    })();
    let stopped = runtime.stop();
    let value = result?;
    stopped?;
    Ok(value)
}
