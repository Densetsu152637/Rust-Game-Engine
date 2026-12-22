//! The tick: clock, terrain snapshot, water body rebuild and wave evaluation.
use super::super::component::{WaterBodyComponent, WaterKind, WaveModel};
use super::buoyancy::apply_buoyancy;
use super::{Body, Ground, MAX_WATER_BODIES, WaterClock, Waters, authored_id};
use crate::runtime::RuntimeLog;
use crate::world::terrain::TerrainComponent;
use crate::{Error, Result};
use bevy_ecs::prelude::*;
use engine_water::{
    GRAVITY, GerstnerSet, OceanSpectrum, RiverSpline, WaterShape, WaterSurface, Waves,
};
use glam::{Mat4, Vec2};
use std::collections::BTreeMap;
use std::sync::Arc;

fn invalid(code: &str, message: impl Into<String>) -> Error {
    Error::new(code, message)
}

fn matrix(world: &World, entity: Entity) -> Result<Mat4> {
    Ok(Mat4::from_cols_array_2d(
        &crate::world_transform(world, entity)?.matrix,
    ))
}

fn snapshot_ground(world: &mut World) -> Arc<Ground> {
    let mut terrains: Vec<(String, Entity)> = crate::walk::with::<TerrainComponent>(world)
        .filter(|e| e.contains::<TerrainComponent>())
        .map(|e| (authored_id(world, e.id()), e.id()))
        .collect();
    terrains.sort();
    let mut ground = Ground::default();
    for (_, entity) in terrains {
        let Ok(field) = crate::world::terrain::heightfield(world, entity) else {
            continue;
        };
        let Ok(m) = matrix(world, entity) else {
            continue;
        };
        if m.determinant().abs() < 1.0e-12 {
            continue;
        }
        ground.terrains.push((field, m, m.inverse()));
    }
    Arc::new(ground)
}

/// Wave time in f64 seconds. It stays f64 until the waves reduce it to a phase: an f32 clock
/// loses a wave's phase after a few hours.
fn wave_clock(clock: &WaterClock, component: &WaterBodyComponent) -> f64 {
    clock.time * f64::from(component.waves.time_scale)
}

fn build(component: &WaterBodyComponent, id: String, revision: u64) -> Result<Body> {
    component.validate()?;
    let mapped = |e: engine_water::Error| invalid(e.code, format!("{id}: {}", e.message));
    let depth = (component.waves.depth > 0.0).then_some(component.waves.depth);
    let gerstner = match component.waves.model {
        WaveModel::Gerstner if !component.waves.gerstner.is_empty() => Some(Arc::new(
            GerstnerSet::new(&component.waves.gerstner, depth, GRAVITY).map_err(mapped)?,
        )),
        _ => None,
    };
    let spectrum = match component.waves.model {
        WaveModel::Fft => Some(Arc::new(
            OceanSpectrum::new(&component.waves.fft, GRAVITY).map_err(mapped)?,
        )),
        _ => None,
    };
    let river = match component.kind {
        WaterKind::River => Some(Arc::new(
            RiverSpline::new(&component.river).map_err(mapped)?,
        )),
        _ => None,
    };
    let half = Vec2::from(component.half_extent);
    let shape = match (&component.kind, &river) {
        (WaterKind::River, Some(river)) => WaterShape::River(river.clone()),
        (WaterKind::Lake, _) => WaterShape::Lake { half_extent: half },
        _ => WaterShape::Ocean { half_extent: half },
    };
    let surface = Arc::new(WaterSurface {
        shape,
        waves: Waves::Flat,
        optics: component.optics.clone(),
        shoreline: component.shoreline.settings(),
        time: 0.0,
    });
    Ok(Body {
        component: component.clone(),
        id,
        spectrum,
        gerstner,
        river,
        surface,
        world_from_local: Mat4::IDENTITY,
        local_from_world: Mat4::IDENTITY,
        revision,
        mesh: None,
        mesh_counts: (0, 0),
        render_path: "hidden",
        notes: Vec::new(),
        wave_time: 0.0,
    })
}

/// Evaluates the waves at the clock. Gerstner phases and FFT mode phases are reduced to one
/// turn in f64 (`omega * t` mod 2 pi), so the surface after ten hours equals the surface at
/// the same phase early in the run; only the reduced phase is converted to f32.
fn advance(body: &mut Body, clock: &WaterClock) -> Result<()> {
    let t = wave_clock(clock, &body.component);
    let (waves, time) = if let Some(set) = &body.gerstner {
        // Baked: the set's phases hold `phase - omega t`, so the surface reads time 0.
        (Waves::Gerstner(Arc::new(set.at_time(t))), 0.0)
    } else if let Some(spectrum) = &body.spectrum {
        let frame = spectrum
            .frame_f64(t)
            .map_err(|e| invalid(e.code, e.message))?;
        let time = frame.time();
        (Waves::Ocean(Arc::new(frame)), time)
    } else {
        (Waves::Flat, 0.0)
    };
    body.wave_time = t as f32;
    let surface = Arc::make_mut(&mut body.surface);
    surface.waves = waves;
    surface.time = time;
    Ok(())
}

/// Builds or refreshes one water body for this tick.
#[allow(clippy::expect_used)] // Invariant: the owner list holds water bodies; the body is built above.
fn update_body(world: &mut World, clock: &WaterClock, id: String, entity: Entity) -> Result<()> {
    let component = world
        .get::<WaterBodyComponent>(entity)
        .cloned()
        .expect("filtered");
    let m = matrix(world, entity)?;
    if !m.is_finite() || m.determinant().abs() < 1.0e-12 {
        return Err(invalid(
            "water.transform",
            format!("{id}: singular transform"),
        ));
    }
    let mut waters = world.resource_mut::<Waters>();
    let rebuild = waters
        .bodies
        .get(&entity)
        .is_none_or(|b| b.component != component || b.id != id);
    if rebuild {
        waters.revisions += 1;
        let revision = waters.revisions;
        let mut body = build(&component, id, revision)?;
        if let Some(old) = waters.bodies.remove(&entity) {
            body.mesh = old.mesh;
        }
        waters.bodies.insert(entity, body);
    }
    let body = waters.bodies.get_mut(&entity).expect("built");
    body.world_from_local = m;
    body.local_from_world = m.inverse();
    advance(body, clock)
}

/// Advances the clock, rebuilds changed water bodies, refreshes the shoreline ground and
/// applies buoyancy impulses. Runs from `world::pre_simulation`, before the physics step.
///
/// # Errors
///
/// Never fails at present: a body that cannot be updated or floated is skipped and reported by
/// [`failure`](super::failure) or in its buoyancy notes.
///
/// # Panics
///
/// When [`Waters`](super::Waters) is present without the [`WaterClock`](super::WaterClock) that
/// [`install`](crate::world::water::install) inserts.
pub fn step_water(world: &mut World, dt: f32) -> Result<()> {
    if !world.contains_resource::<Waters>() {
        return Ok(());
    }
    {
        let mut clock = world.resource_mut::<WaterClock>();
        clock.time += f64::from(dt.max(0.0));
        clock.ticks += 1;
    }
    let clock = *world.resource::<WaterClock>();
    let mut owners: Vec<(String, Entity)> = crate::walk::with::<WaterBodyComponent>(world)
        .filter(|e| e.contains::<WaterBodyComponent>())
        .map(|e| (authored_id(world, e.id()), e.id()))
        .collect();
    owners.sort();
    // Bodies past the cap are skipped (and dropped if they were served before), not an error
    // for the whole tick.
    let mut failures = BTreeMap::new();
    if owners.len() > MAX_WATER_BODIES {
        for (id, entity) in owners.split_off(MAX_WATER_BODIES) {
            failures.insert(
                entity,
                format!(
                    "water.capacity: At most {MAX_WATER_BODIES} engine.WaterBody entities; \
                     `{id}` is ignored"
                ),
            );
        }
    }
    // Drop bodies whose component went away.
    let live: Vec<Entity> = owners.iter().map(|(_, e)| *e).collect();
    let stale: Vec<Entity> = world
        .resource::<Waters>()
        .bodies
        .keys()
        .filter(|e| !live.contains(e))
        .copied()
        .collect();
    for entity in stale {
        if let Some(body) = world.resource_mut::<Waters>().bodies.remove(&entity)
            && let Some(mesh) = body.mesh
        {
            world.despawn(mesh);
        }
    }
    let ground = snapshot_ground(world);
    for (id, entity) in owners {
        if let Err(error) = update_body(world, &clock, id, entity) {
            failures.insert(entity, error.to_string());
            // A body that cannot be updated is not queried with stale state either.
            if let Some(body) = world.resource_mut::<Waters>().bodies.remove(&entity)
                && let Some(mesh) = body.mesh
            {
                world.despawn(mesh);
            }
        }
    }
    let fresh: Vec<String> = {
        let previous = &world.resource::<Waters>().failures;
        failures
            .iter()
            .filter(|(entity, message)| previous.get(*entity) != Some(message))
            .map(|(entity, message)| format!("water entity:{}: {message}", entity.to_bits()))
            .collect()
    };
    if let Some(mut log) = world.get_resource_mut::<RuntimeLog>() {
        log.0.extend(fresh);
    }
    {
        let mut waters = world.resource_mut::<Waters>();
        waters.ground = ground;
        waters.failures = failures;
    }
    apply_buoyancy(world, dt)
}
