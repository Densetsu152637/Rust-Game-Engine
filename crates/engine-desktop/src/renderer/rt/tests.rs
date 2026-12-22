use super::host::withdraws_reflections;
use super::{SHADER, effects_settings};
use engine_project::raytracing::RayTracing;
use engine_render_pipeline::SsrSettings;
use engine_render_rt::RtEffectsSettings;

#[test]
fn reflections_are_withdrawn_only_when_ssr_will_run() {
    let ssr = SsrSettings::default();
    assert!(ssr.intensity > 0.0);
    // No device, requested, SSR runs: hand the view to SSR.
    assert!(withdraws_reflections(Some(&ssr), None, true, true));
    assert!(withdraws_reflections(Some(&ssr), Some(true), true, true));
    // An RT device keeps the request (SSR is superseded there).
    assert!(!withdraws_reflections(Some(&ssr), None, true, false));
    // Nothing requested, nothing to withdraw.
    assert!(!withdraws_reflections(Some(&ssr), None, false, true));
    // No SSR settings, or SSR switched off, or zero intensity: SSR will
    // not run, so the request stays.
    assert!(!withdraws_reflections(None, None, true, true));
    assert!(!withdraws_reflections(Some(&ssr), Some(false), true, true));
    let silent = SsrSettings {
        intensity: 0.0,
        ..ssr
    };
    assert!(!withdraws_reflections(Some(&silent), None, true, true));
}

#[test]
fn the_integration_shader_validates() {
    let module = naga::front::wgsl::parse_str(SHADER).expect("parses");
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .expect("validates");
}

#[test]
fn authored_settings_map_field_by_field() {
    let mut authored = RayTracing::default();
    authored.ambient_occlusion.enabled = true;
    authored.ambient_occlusion.radius = 2.5;
    authored.diffuse_gi.bounces = 3;
    authored.denoiser.phi_normal = 64.0;
    let s = effects_settings(&authored);
    assert!(s.ambient_occlusion.enabled && !s.shadows.enabled);
    assert_eq!(s.ambient_occlusion.radius, 2.5);
    assert_eq!(s.diffuse_gi.bounces, 3);
    assert_eq!(s.denoiser.phi_normal, 64.0);
    // Defaults agree between the authored component and the RT crate.
    let defaults = effects_settings(&RayTracing::default());
    assert_eq!(defaults, RtEffectsSettings::default());
    s.validate().unwrap();
}
