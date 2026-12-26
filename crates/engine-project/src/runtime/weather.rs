//! Apply camera weather only to the extracted data. The scene and its saved
//! camera, sun, and other authored components remain unchanged.
use crate::Result;
use crate::lights::{DirectionalLight, LightInstance3D, SceneLight};
use crate::rendering3d::{
    Camera3D, Clouds3D, Fog3D, SceneRenderFrame, Weather3D, WeatherPreset, WeatherQuality,
};

mod particles;
mod thunder;
pub(super) use thunder::{pulse, stop, tick};

const FIRST_STRIKE: f64 = 1.0;
const STRIKE_PERIOD: f64 = 8.0;

fn last_strike(time: f64) -> f64 {
    FIRST_STRIKE + ((time - FIRST_STRIKE) / STRIKE_PERIOD).floor() * STRIKE_PERIOD
}

struct Air {
    coverage: f32,
    extinction: f32,
    falloff: f32,
    sunlight: f32,
    dust: f32,
}

fn air(preset: WeatherPreset) -> Air {
    use WeatherPreset::*;
    let (coverage, extinction, falloff, sunlight) = match preset {
        Clear => (0.0, 0.0, 0.0, 1.0),
        Cloudy => (0.51, 0.0, 0.0, 0.85),
        Overcast => (1.0, 0.0, 0.0, 0.45),
        Fog => (0.7, 0.055, 0.01, 0.65),
        GroundMist => (0.0, 0.24, 0.9, 0.92),
        Rain => (0.86, 0.006, 0.035, 0.6),
        Thunderstorm => (1.0, 0.014, 0.03, 0.22),
        Snow => (0.91, 0.018, 0.02, 0.79),
        Hail => (0.96, 0.01, 0.02, 0.49),
        Sandstorm => (0.32, 0.092, 0.018, 0.58),
    };
    Air {
        coverage,
        extinction,
        falloff,
        sunlight,
        dust: if preset == Sandstorm { 1.0 } else { 0.0 },
    }
}

pub(super) fn atmosphere(camera: &mut Camera3D, weather: Weather3D, time: f64) -> f32 {
    let a = air(weather.from.unwrap_or(weather.preset));
    let b = air(weather.preset);
    let t = weather.blend(time);
    let mix = |x: f32, y: f32| x * (1.0 - t) + y * t;
    let wind = [weather.wind[0], 0.0, weather.wind[1]];
    let high = weather.quality == WeatherQuality::High;
    camera.atmosphere.get_or_insert_default();
    let coverage = mix(a.coverage, b.coverage);
    camera.clouds = (coverage > 0.0).then_some(Clouds3D {
        coverage,
        density: 0.005 * coverage,
        primary_steps: if high { 32 } else { 12 },
        light_steps: if high { 4 } else { 2 },
        downscale: if high { 2 } else { 4 },
        noise_octaves: if high { 3 } else { 2 },
        noise_seed: weather.seed,
        wind,
        ..Default::default()
    });
    let density = mix(a.extinction, b.extinction);
    let dust = mix(a.dust, b.dust);
    camera.fog = (density > 0.0).then_some(Fog3D {
        density,
        height_falloff: mix(a.falloff, b.falloff),
        base_height: weather.ground_height,
        albedo: [0.85, 0.88 - dust * 0.36, 0.94 - dust * 0.74],
        sky_distance: 160.0,
        wind,
        noise_amount: 0.55 * dust,
        noise_seed: weather.seed,
        noise_steps: if high { 12 } else { 4 },
        ..Default::default()
    });
    mix(a.sunlight, b.sunlight)
}

pub(super) fn apply(frame: &mut SceneRenderFrame, pulse: f32) -> Result<()> {
    let Some(instance) = &mut frame.camera3d else {
        return Ok(());
    };
    let Some(weather) = instance.camera.weather else {
        return Ok(());
    };
    let sunlight = atmosphere(&mut instance.camera, weather, frame.scene_time);
    // Respect changes that reduce or disable flashes during a pulse.
    let flash = pulse
        .min(weather.lightning)
        .min(weather.storm(frame.scene_time));
    let lighting = &mut instance.camera.lighting;
    lighting.ambient = (lighting.ambient + flash * 0.5).min(1.0);
    let sun = frame
        .lights
        .iter_mut()
        .find_map(|light| match &mut light.light {
            SceneLight::Directional(sun) => Some(sun),
            _ => None,
        });
    let exposed = |lux: f32| (lux * sunlight + flash * 18.0).min(200_000.0);
    if let Some(sun) = sun {
        sun.lux = exposed(sun.lux);
    } else {
        let sun = DirectionalLight::default();
        frame.lights.push(LightInstance3D::directional_toward(
            "engine.weather.sun",
            [0.4, 0.7, 0.25],
            DirectionalLight {
                lux: exposed(sun.lux),
                ..sun
            },
        )?);
    }
    if let Some(draw) = particles::draw(
        weather,
        instance.world,
        frame.scene_time,
        frame.applied_origin,
    ) {
        if frame.meshes.iter().any(|mesh| mesh.id == draw.id) {
            return Err(crate::Error::new(
                "render.weather.id",
                "Weather reserves engine.weather.particles for the precipitation draw",
            ));
        }
        frame.meshes.push(draw);
    }
    Ok(())
}
