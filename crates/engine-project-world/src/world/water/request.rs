//! The report of a headless water query and its `World` reads. `engine-project` runs the scene
//! (`world::water::sample_scene`) and calls [`sample_world`] on the resulting world.
use super::component::{WaterBodyComponent, WaterKind, WaveModel};
use super::service::{status, water_at_filtered};
use crate::{Error, Result};
use bevy_ecs::prelude::*;
use glam::Vec3;
use serde::Serialize;

/// One water body in a [`SampleReport`].
#[derive(Clone, Debug, Serialize)]
pub struct SampledBody {
    /// Authored id of the body.
    pub id: String,
    /// Ocean, lake or river.
    pub kind: WaterKind,
    /// Wave model.
    pub model: WaveModel,
    /// Wave time of the surface in seconds.
    pub wave_time: f32,
    /// Gerstner: Lipschitz constant of the horizontal displacement.
    pub lipschitz: Option<f32>,
    /// Gerstner: factor applied to the wave steepness.
    pub steepness_scale: Option<f32>,
    /// FFT: significant wave height in metres.
    pub significant_height: Option<f32>,
    /// River: discharge in m^3/s.
    pub discharge: Option<f32>,
    /// River: length in metres.
    pub river_length: Option<f32>,
    /// Whether terrain shapes the shoreline.
    pub shoreline_ground: bool,
    /// Remarks on the body's settings and drawing.
    pub notes: Vec<String>,
}
/// Underwater fog of a sampled point.
#[derive(Clone, Debug, Serialize)]
pub struct SampledFog {
    /// Fog colour.
    pub color: [f32; 3],
    /// Fog density per metre.
    pub density: f32,
    /// Light left per colour channel at the point's depth.
    pub transmittance: [f32; 3],
    /// `1 - exp(-density * 10 m)`.
    pub factor_10m: f32,
}
/// The water at one sampled point (`water: None` where there is none).
#[derive(Clone, Debug, Serialize)]
pub struct SampledPoint {
    /// The sampled world position.
    pub point: [f32; 3],
    /// Id of the body covering the point.
    pub water: Option<String>,
    /// World height of the surface.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub surface_height: Option<f32>,
    /// Depth below the surface, negative above it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<f32>,
    /// Whether the point is below the surface.
    pub underwater: bool,
    /// Underwater fog, when below the surface.
    pub fog: Option<SampledFog>,
    /// Surface normal, world space.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub normal: Option<[f32; 3]>,
    /// Water velocity, world space.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub velocity: Option<[f32; 3]>,
    /// Foam on wave crests.
    pub crest_foam: f32,
    /// Foam from the shoreline.
    pub shore_foam: f32,
    /// Shoreline wave amplitude factor.
    pub amplitude: f32,
    /// Error left by the wave surface inversion.
    pub residual: f32,
}
/// Result of `sample_scene`.
#[derive(Clone, Debug, Serialize)]
pub struct SampleReport {
    /// Ticks the scene ran.
    pub ticks: u32,
    /// Water clock (s).
    pub time: f64,
    /// Every water body with a status, by id.
    pub bodies: Vec<SampledBody>,
    /// One sample per requested point, in order.
    pub samples: Vec<SampledPoint>,
}

/// Reports every water body of `world` and the water at each world point (optionally only body
/// `water`), as the state after `ticks` ticks. The caller has checked `ticks` and `points`.
///
/// # Errors
///
/// `water.query.invalid` when `world` has no water body with the id `water`.
///
/// # Panics
///
/// Without the [`WaterClock`](super::WaterClock) resource, which [`install`](super::install)
/// inserts.
#[doc(hidden)]
pub fn sample_world(
    world: &World,
    ticks: u32,
    points: &[[f32; 3]],
    water: Option<&str>,
) -> Result<SampleReport> {
    let mut bodies: Vec<(String, Entity)> = crate::walk::with::<WaterBodyComponent>(world)
        .filter(|e| e.contains::<WaterBodyComponent>())
        .filter_map(|e| {
            world
                .get::<crate::runtime::AuthoredId>(e.id())
                .map(|a| (a.id.clone(), e.id()))
        })
        .collect();
    bodies.sort();
    if let Some(id) = water
        && !bodies.iter().any(|(b, _)| b == id)
    {
        return Err(Error::new(
            "water.query.invalid",
            format!("no engine.WaterBody entity {id}"),
        ));
    }
    let listed = bodies
        .iter()
        .filter_map(|(id, e)| {
            let s = status(world, *e)?;
            Some(SampledBody {
                id: id.clone(),
                kind: s.kind,
                model: s.model,
                wave_time: s.wave_time,
                lipschitz: s.lipschitz,
                steepness_scale: s.steepness_scale,
                significant_height: s.significant_height,
                discharge: s.discharge,
                river_length: s.river_length,
                shoreline_ground: s.shoreline_ground,
                notes: s.notes,
            })
        })
        .collect();
    let samples = points
        .iter()
        .map(|p| match water_at_filtered(world, Vec3::from(*p), water) {
            None => SampledPoint {
                point: *p,
                water: None,
                surface_height: None,
                depth: None,
                underwater: false,
                fog: None,
                normal: None,
                velocity: None,
                crest_foam: 0.0,
                shore_foam: 0.0,
                amplitude: 0.0,
                residual: 0.0,
            },
            Some(q) => SampledPoint {
                point: *p,
                water: Some(q.id),
                surface_height: Some(q.surface_height),
                depth: Some(q.depth),
                underwater: q.underwater.is_some(),
                fog: q.underwater.map(|u| SampledFog {
                    color: u.fog_color,
                    density: u.fog_density,
                    transmittance: u.transmittance,
                    factor_10m: u.fog_factor(10.0),
                }),
                normal: Some(q.normal.to_array()),
                velocity: Some(q.velocity.to_array()),
                crest_foam: q.crest_foam,
                shore_foam: q.shore_foam,
                amplitude: q.amplitude,
                residual: q.residual,
            },
        })
        .collect();
    Ok(SampleReport {
        ticks,
        time: world.resource::<super::WaterClock>().time,
        bodies: listed,
        samples,
    })
}
