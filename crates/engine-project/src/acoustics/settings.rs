//! Tracing and mixer settings of an authored environment.
use super::{air::air_np_per_m, components::*};
use engine_acoustics::PropagationSettings;
use engine_audio::acoustic::MixerEnvironment;

/// Tracing settings of an environment.
pub fn propagation_settings(env: &AcousticEnvironment) -> PropagationSettings {
    let q = &env.quality;
    PropagationSettings {
        occlusion_rays: q.occlusion_rays,
        reflection_order: q.reflection_order,
        max_reflections: q.max_reflections,
        er_rays: q.er_rays,
        reverb_rays: q.reverb_rays,
        max_bounces: q.max_bounces,
        histogram_bin_s: q.histogram_bin_ms / 1000.0,
        histogram_length_s: q.histogram_length_s,
        late_start_s: q.late_start_ms / 1000.0,
        receiver_radius_m: q.receiver_radius_m,
        speed_of_sound: env.speed_of_sound,
        air_np_per_m: air_np_per_m(&env.air),
        seed: env.seed,
        time_budget_us: (q.time_budget_ms * 1000.0) as u32,
        diffraction: q.diffraction,
        diffraction_max_detour_m: q.diffraction_max_detour_m,
    }
}
/// Mixer-wide settings of an environment.
pub fn mixer_environment(env: &AcousticEnvironment) -> MixerEnvironment {
    MixerEnvironment {
        renderer: env.renderer.into(),
        reverb: if env.reverb_source == ReverbSource::Off {
            engine_audio::acoustic::ReverbRenderer::Off
        } else {
            env.reverb.into()
        },
        speed_of_sound: env.speed_of_sound,
        air_np_per_m: air_np_per_m(&env.air),
        ..MixerEnvironment::default()
    }
}
