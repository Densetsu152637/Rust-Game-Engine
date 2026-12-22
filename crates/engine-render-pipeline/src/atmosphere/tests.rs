//! Unit tests of the settings, controls, uniform, registration and shaders.

use super::gpu::{AERIAL_WGSL, SKY_VIEW_WGSL, SKY_WGSL, lut_source, pass_source};
use super::*;
use crate::feature::Stage;
use crate::lights::Light;
use glam::Vec3;

fn bad(change: impl FnOnce(&mut AtmosphereSettings)) -> bool {
    let mut settings = AtmosphereSettings::default();
    change(&mut settings);
    settings.validate().is_err()
}

#[test]
fn defaults_validate_and_physical_ranges_are_enforced() {
    AtmosphereSettings::default().validate().unwrap();
    assert!(bad(|s| s.planet_radius = f32::NAN));
    assert!(bad(|s| s.planet_radius = 10.0));
    assert!(bad(|s| s.planet_radius = 1.0e9));
    assert!(bad(|s| s.atmosphere_radius = s.planet_radius));
    assert!(bad(|s| s.atmosphere_radius = s.planet_radius + 10.0));
    assert!(bad(|s| s.atmosphere_radius = s.planet_radius + 2.0e7));
    assert!(bad(|s| s.rayleigh_scattering[1] = -1.0e-6));
    assert!(bad(|s| s.rayleigh_scattering[2] = f32::INFINITY));
    assert!(bad(|s| s.mie_scattering = 0.1));
    assert!(bad(|s| s.mie_absorption = f32::NAN));
    assert!(bad(|s| s.ozone_absorption[0] = -1.0));
    assert!(bad(|s| s.rayleigh_scale_height = 0.0));
    assert!(bad(|s| s.mie_scale_height = f32::INFINITY));
    assert!(bad(|s| s.mie_anisotropy = 1.0));
    assert!(bad(|s| s.mie_anisotropy = -0.995));
    assert!(bad(|s| s.ozone_width = 0.0));
    assert!(bad(|s| s.ozone_center_height = -1.0));
    assert!(bad(|s| s.ground_albedo[2] = 1.1));
    assert!(bad(|s| s.sun_angular_diameter = 0.6));
    assert!(bad(|s| s.sun_angular_diameter = -0.1));
    assert!(bad(|s| s.intensity = 1001.0));
    assert!(bad(|s| s.aerial_perspective_scale = f32::NAN));
    // Zero is a valid extreme: no medium, no disk, no aerial perspective.
    AtmosphereSettings {
        rayleigh_scattering: [0.0; 3],
        mie_scattering: 0.0,
        sun_angular_diameter: 0.0,
        aerial_perspective_scale: 0.0,
        ..Default::default()
    }
    .validate()
    .unwrap();
}

#[test]
fn controls_keep_views_independent_and_reject_without_mutation() {
    let controls = AtmosphereControls::default();
    let (a, b) = (ViewId(3), ViewId(4));
    let frame = AtmosphereFrame::new(AtmosphereSettings::default(), 120.0).unwrap();
    controls.set(a, Some(frame)).unwrap();
    assert_eq!(controls.get(a).unwrap(), Some(frame));
    assert!(controls.get(b).unwrap().is_none());
    let invalid = AtmosphereFrame {
        settings: AtmosphereSettings {
            intensity: -1.0,
            ..Default::default()
        },
        camera_altitude: 0.0,
        sun_irradiance: None,
    };
    assert!(controls.set(a, Some(invalid)).is_err());
    assert_eq!(
        controls.get(a).unwrap(),
        Some(frame),
        "rejected set kept state"
    );
    assert!(AtmosphereFrame::new(AtmosphereSettings::default(), f64::NAN).is_err());
    for sun in [
        [-1.0, 0.0, 0.0],
        [0.0, f32::NAN, 0.0],
        [0.0, 0.0, f32::INFINITY],
    ] {
        let dark = AtmosphereFrame {
            sun_irradiance: Some([[1.0; 3], sun, [0.0; 3], [0.0; 3]]),
            ..frame
        };
        assert!(controls.set(a, Some(dark)).is_err(), "{sun:?}");
    }
    controls.set(b, Some(frame)).unwrap();
    assert_eq!(controls.view_count(), 2);
    controls.set(a, None).unwrap();
    assert_eq!((controls.view_count(), controls.get(a).unwrap()), (1, None));
}

#[test]
fn altitude_is_absolute_and_rebasing_invariant() {
    // The same absolute height under two different floating origins.
    let a = absolute_altitude(0.0, 5000.0);
    let b = absolute_altitude(4000.0, 1000.0);
    let c = absolute_altitude(-2_000_000.0, 2_005_000.0);
    assert_eq!((a, b, c), (5000.0, 5000.0, 5000.0));
    // A far origin keeps sub-metre precision that an f32 sum would lose.
    let far = absolute_altitude(1.0e9, 1.7);
    assert!((far - 1_000_000_001.7).abs() < 1e-6);
    let frame = AtmosphereFrame::new(AtmosphereSettings::default(), -3.0).unwrap();
    assert_eq!(frame.shader_altitude(), 0.0, "below the surface clamps");
    let lost = AtmosphereFrame::new(AtmosphereSettings::default(), f64::MAX).unwrap();
    assert_eq!(lost.shader_altitude(), 1.0e12, "squares stay finite in f32");
}

#[test]
fn uniform_layout_is_ten_vec4s_and_carries_the_settings() {
    assert_eq!(std::mem::size_of::<AtmosphereUniform>(), 160);
    let settings = AtmosphereSettings {
        sun_angular_diameter: 0.02,
        intensity: 2.0,
        aerial_perspective_scale: 5.0,
        ..Default::default()
    };
    let mut frame = AtmosphereFrame::new(settings, 250.0).unwrap();
    let u = AtmosphereUniform::new(&frame);
    assert_eq!(u.rayleigh[3], 8000.0);
    assert_eq!(u.mie, [3.996e-6, 0.444e-6, 1200.0, 0.8]);
    assert_eq!(u.layer, [25_000.0, 15_000.0, 5.0, 0.01]);
    assert_eq!(u.ground[3], 2.0);
    assert_eq!(u.geometry, [6_360_000.0, 100_000.0, 250.0, 0.0]);
    assert_eq!(u.suns, [[0.0; 4]; MAX_SUNS], "the light list's suns");
    frame.sun_irradiance = Some([[1.0, 2.0, 3.0], [4.0; 3], [0.0; 3], [0.0; 3]]);
    let u = AtmosphereUniform::new(&frame);
    assert_eq!(u.suns[0], [1.0, 2.0, 3.0, 1.0]);
    assert_eq!(u.suns[1], [4.0, 4.0, 4.0, 1.0]);
    assert_eq!(u.for_sun(2).geometry, [6_360_000.0, 100_000.0, 250.0, 2.0]);
    let [r, g, b, _] = u.ozone;
    assert_eq!(u.with_volume(7.0).ozone, [r, g, b, 7.0]);
}

#[test]
fn descriptors_are_disabled_by_default_in_the_right_stages() {
    let controls = AtmosphereControls::default();
    let mut registry = crate::builtin_registry().unwrap();
    register_features(&mut registry, &controls).unwrap();
    let sky = registry.descriptor(ATMOSPHERE_FEATURE).unwrap();
    let aerial = registry.descriptor(ATMOSPHERE_AERIAL_FEATURE).unwrap();
    assert_eq!(
        (sky.stage, aerial.stage),
        (Stage::Sky, Stage::OpaqueEffects)
    );
    assert!(!sky.enabled_by_default && !aerial.enabled_by_default);
    let names = registry.names();
    let at = |n: &str| names.iter().position(|x| *x == n).unwrap();
    assert!(at("engine.opaque") < at(ATMOSPHERE_FEATURE));
    assert!(at(ATMOSPHERE_FEATURE) < at(ATMOSPHERE_AERIAL_FEATURE));
    assert!(at(ATMOSPHERE_AERIAL_FEATURE) < at("engine.transparent"));
    // The surface inputs are filled before anything is shaded.
    for name in [
        ATMOSPHERE_LIGHTING_FEATURE,
        ATMOSPHERE_AERIAL_VOLUME_FEATURE,
    ] {
        let input = registry.descriptor(name).unwrap();
        assert!(input.stage == Stage::Prepare && !input.enabled_by_default);
        assert!(at(name) < at("engine.opaque"));
    }
}

#[test]
fn opaque_effects_run_decals_then_ssr_then_aerial_perspective() {
    let mut registry = crate::builtin_registry().unwrap();
    register_features(&mut registry, &AtmosphereControls::default()).unwrap();
    let names = registry.names();
    let at = |n: &str| names.iter().position(|x| *x == n).unwrap();
    assert!(at("engine.surface_material") < at("engine.ssr"));
    assert!(at("engine.decals") < at("engine.ssr"));
    assert!(at("engine.ssr") < at(ATMOSPHERE_AERIAL_FEATURE));
}

/// `(group, binding)` of every resource the module declares.
fn bindings(module: &naga::Module) -> Vec<(u32, u32)> {
    let mut found: Vec<_> = module
        .global_variables
        .iter()
        .filter_map(|(_, variable)| variable.binding.as_ref())
        .map(|binding| (binding.group, binding.binding))
        .collect();
    found.sort_unstable();
    found
}

#[test]
fn shaders_compose_validate_and_number_their_bindings_in_order() {
    let composer = crate::ShaderComposer::new();
    for (pass, count) in [(SKY_VIEW_WGSL, 4), (SKY_WGSL, 7), (AERIAL_WGSL, 6)] {
        let source = composer.compose(&pass_source(pass)).unwrap();
        let module = crate::validate_wgsl(&source).unwrap();
        let own: Vec<_> = bindings(&module)
            .into_iter()
            .filter(|(group, _)| *group == 1)
            .collect();
        assert_eq!(own, (0..count).map(|b| (1, b)).collect::<Vec<_>>());
    }
    // The table passes need neither the composer nor the view.
    let module = crate::validate_wgsl(&lut_source()).unwrap();
    assert_eq!(bindings(&module), [(0, 0), (0, 1), (0, 2)]);
}

#[test]
fn the_shader_uniform_has_the_size_of_the_rust_one() {
    let module = crate::validate_wgsl(&lut_source()).unwrap();
    let size = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("Atmosphere"))
        .map(|(_, ty)| match ty.inner {
            naga::TypeInner::Struct { span, .. } => span as usize,
            _ => 0,
        });
    assert_eq!(size, Some(std::mem::size_of::<AtmosphereUniform>()));
}

/// A frame at 2 m and a light list with a lamp before two suns, the second one
/// at the zenith.
fn sunlit(elevation_degrees: f32, lux: f32) -> (AtmosphereFrame, LightList) {
    let e = elevation_degrees.to_radians();
    let travel = Vec3::new(-e.cos(), -e.sin(), 0.0);
    let lights = LightList {
        lights: vec![
            Light::point(Vec3::ZERO, Vec3::ONE, 5.0, 10.0),
            Light::directional(travel, Vec3::new(1.0, 0.9, 0.8), lux),
            Light::directional(Vec3::NEG_Y, Vec3::ONE, 1.0),
        ],
    };
    let frame = AtmosphereFrame::new(AtmosphereSettings::default(), 2.0).unwrap();
    (frame, lights)
}

#[test]
fn attenuating_reddens_every_sun_by_its_own_path_and_no_lamp() {
    let (mut frame, mut lights) = sunlit(3.0, 4.0);
    let before = lights.clone();
    frame.attenuate_sun(&mut lights);
    frame.validate().unwrap();
    lights.validate().unwrap();
    assert_eq!(lights.lights[0], before.lights[0]);
    let kept = frame.sun_irradiance.unwrap();
    for (kept, expected) in kept[0].into_iter().zip([4.0, 3.6, 3.2]) {
        assert!((kept - expected).abs() < 1e-5, "unattenuated: {kept}");
    }
    assert_eq!(kept[1..], [[1.0; 3], [0.0; 3], [0.0; 3]]);
    // Straight down through the least air.
    let zenith = lights.lights[2].color;
    assert!(zenith.x < 1.0 && zenith.x > zenith.y && zenith.y > zenith.z);
    assert!(zenith.z > 0.7, "{zenith}");
    let (sun, authored) = (lights.lights[1], before.lights[1]);
    assert_eq!(sun.intensity, authored.intensity);
    let share = sun.color / authored.color;
    assert!(
        share.x > 2.0 * share.y && share.y > 2.0 * share.z,
        "{share}"
    );
    assert!(share.x < 1.0 && share.z > 0.0, "{share}");
}

#[test]
fn a_set_sun_goes_dark_on_surfaces_but_keeps_lighting_the_sky() {
    let (mut frame, mut lights) = sunlit(-3.0, 4.0);
    frame.attenuate_sun(&mut lights);
    assert_eq!(lights.lights[1].color, Vec3::ZERO);
    assert!(frame.sun_irradiance.unwrap()[0][0] > 3.9);
    assert_eq!(lights.lights.len(), 3, "the sky still finds its direction");
    lights.validate().unwrap();
}

#[test]
fn lights_after_the_last_sun_are_not_part_of_the_atmosphere() {
    let sun = Light::directional(Vec3::new(1.0, -0.2, 0.0), Vec3::ONE, 2.0);
    let mut lights = LightList {
        lights: vec![sun; MAX_SUNS + 1],
    };
    let mut frame = AtmosphereFrame::new(AtmosphereSettings::default(), 2.0).unwrap();
    frame.attenuate_sun(&mut lights);
    for attenuated in &lights.lights[..MAX_SUNS] {
        assert!(attenuated.color.x < 1.0);
    }
    assert_eq!(lights.lights[MAX_SUNS], sun);
    assert_eq!(frame.sun_irradiance, Some([[2.0; 3]; MAX_SUNS]));
}

#[test]
fn the_sun_is_left_alone_without_an_atmosphere_to_cross() {
    let (mut frame, mut lights) = sunlit(3.0, 4.0);
    let before = lights.clone();
    frame.settings.intensity = 0.0;
    frame.attenuate_sun(&mut lights);
    assert_eq!((&lights, frame.sun_irradiance), (&before, None));
    // No directional light at all.
    frame.settings.intensity = 1.0;
    lights.lights.truncate(1);
    frame.attenuate_sun(&mut lights);
    assert_eq!(frame.sun_irradiance, None);
    // An absurd light stays finite.
    let (mut frame, mut lights) = sunlit(3.0, f32::MAX);
    frame.attenuate_sun(&mut lights);
    frame.validate().unwrap();
    assert!(lights.lights[1].color.is_finite());
}
