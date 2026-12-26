//! Thunder uses the same strike times as the flash. There is at most one
//! pending arrival since the maximum delay is shorter than the strike period.
use super::last_strike;
use crate::{Error, Result, audio::RuntimeAudio, runtime::render3d::active_camera3d};
use bevy_ecs::prelude::{Entity, Resource, World};
use engine_audio::{AudioError, Clip, PlayOptions, VoiceHandle};
use std::sync::Arc;

#[derive(Resource, Default)]
struct Thunder {
    // Only an observed strike can produce a flash, even with no mixer.
    strike: Option<(Entity, f64, f32)>,
    pending: Option<(Entity, f64, f32)>,
    clip: Option<Arc<Clip>>,
    voice: Option<VoiceHandle>,
}

fn diagnostic(error: AudioError) -> Error {
    Error::new(error.code(), error.message().to_owned())
}

// A brief broadband crack feeding a slower, darker rumble with two echoes.
// Run on the simulation thread only once per storm scene, outside the mixer.
fn generate() -> Result<Arc<Clip>> {
    const RATE: u32 = 24_000;
    let mut seed = 0xbabed00du32;
    let (mut low, mut rumble) = (0.0, 0.0);
    let samples = (0..RATE * 2)
        .map(|i| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let noise = (seed >> 8) as f32 / 8388608.0 - 1.0;
            low += 0.09 * (noise - low);
            rumble += 0.045 * (low - rumble);
            let t = i as f32 / RATE as f32;
            let echo = |at: f32| (-14.0 * (t - at).abs()).exp();
            let tail = (-1.85 * t).exp() + 0.34 * echo(0.38) + 0.23 * echo(0.81);
            let crack = noise * 0.24 * (-19.0 * t).exp();
            let fade = (t * 400.0).min(1.0) * ((2.0 - t) * 10.0).min(1.0);
            ((crack + 2.8 * rumble * tail) * fade).clamp(-1.0, 1.0)
        })
        .collect();
    Clip::new(RATE, 1, samples).map_err(diagnostic)
}

pub(in crate::runtime) fn pulse(world: &World, camera: Entity, now: f64) -> f32 {
    let Some((_, at, intensity)) = world
        .get_resource::<Thunder>()
        .and_then(|s| s.strike)
        .filter(|(owner, _, _)| *owner == camera)
    else {
        return 0.0;
    };
    let remaining = (1.0 - ((now - at) / 0.32) as f32).clamp(0.0, 1.0);
    remaining * remaining * intensity
}

pub(in crate::runtime) fn tick(world: &mut World, before: f64, now: f64) -> Result<()> {
    let strike = last_strike(now);
    if strike > before
        && let Some((entity, camera)) = active_camera3d(world)
        && let Some(weather) = camera.weather
    {
        weather.validate()?;
        let weight = weather.storm(strike);
        if weight > 0.0 {
            let gain = weather.thunder * weight;
            let audible = gain > 0.0 && world.contains_resource::<RuntimeAudio>();
            world.init_resource::<Thunder>();
            let mut state = world.resource_mut::<Thunder>();
            state.strike = Some((entity, strike, weather.lightning * weight));
            if !audible {
                return Ok(());
            }
            let arrival = strike + f64::from(weather.strike_distance) / 343.0;
            state.pending = Some((entity, arrival, gain));
            if state.clip.is_none() {
                state.clip = Some(generate()?);
            }
        }
    }
    let Some(state) = world.get_resource::<Thunder>() else {
        return Ok(());
    };
    let Some((entity, _, gain)) = state.pending.filter(|(_, at, _)| *at <= now) else {
        return Ok(());
    };
    let current = active_camera3d(world)
        .filter(|(id, _)| *id == entity)
        .and_then(|(_, camera)| camera.weather);
    let mut voice = None;
    if let Some(weather) = current.filter(|w| w.thunder > 0.0)
        && let Some(clip) = &state.clip
    {
        let options = PlayOptions {
            gain: gain.min(weather.thunder),
            ..Default::default()
        };
        let control = &world.resource::<RuntimeAudio>().control;
        if let Some(old) = state.voice {
            control.stop(old);
        }
        voice = Some(control.play(clip.clone(), options).map_err(diagnostic)?);
    }
    let mut state = world.resource_mut::<Thunder>();
    state.pending = None;
    state.voice = voice.or(state.voice);
    Ok(())
}

pub(in crate::runtime) fn stop(world: &mut World) {
    if let Some(state) = world.remove_resource::<Thunder>()
        && let Some(handle) = state.voice
        && let Some(audio) = world.get_resource::<RuntimeAudio>()
    {
        audio.control.stop(handle);
    }
}
