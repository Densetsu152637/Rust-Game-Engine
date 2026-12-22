//! The curved layer and the sunlight of an atmosphere.

use super::*;

const EARTH: f64 = 6.36e6;

/// The default layer, 1500 m to 3500 m, around a planet of `radius` metres.
fn shell(radius: f64) -> Shell {
    let settings = CloudSettings {
        planet_radius: radius as f32,
        ..Default::default()
    };
    frame_with(settings, [0.0; 3], 0.0).shell()
}

/// Distance from the planet's centre `t` metres along a ray from `altitude`.
fn centre_distance(altitude: f64, mu: f64, t: f64) -> f64 {
    let (x, y) = ((1.0 - mu * mu).sqrt() * t, EARTH + altitude + mu * t);
    x.hypot(y)
}

#[test]
fn a_shell_crosses_the_spheres_and_stops_at_the_planet() {
    let shell = shell(EARTH);
    let far = 1.0e7;
    // From the ground: the ends lie on the two spheres, at the horizon too.
    for mu in [1.0, 0.3, 0.01, 0.0] {
        let (lo, hi) = shell.interval(2.0 - 1500.0, mu, far).unwrap();
        for (t, altitude) in [(lo, 1500.0), (hi, 3500.0)] {
            let at = centre_distance(2.0, mu, t) - EARTH;
            assert!((at - altitude).abs() < 1e-3, "mu {mu}: {at} at {t}");
            let height = shell.height(2.0 - 1500.0, mu, t);
            assert!((height + 1500.0 - altitude).abs() < 1e-3);
        }
    }
    // A level ray meets the base at the horizon distance, about 138 km away.
    let (lo, _) = shell.interval(-1500.0, 0.0, far).unwrap();
    assert!((lo - (1500.0 * (2.0 * EARTH + 1500.0)).sqrt()).abs() < 1.0);
    assert!(shell.interval(-1500.0, 0.0, 40_000.0).is_none(), "limit");
    // Below the horizon the planet hides the layer.
    assert!(shell.interval(2.0 - 1500.0, -0.01, far).is_none());
    assert!(shell.interval(-1500.0, -1.0e-6, far).is_none());
    // From above: down to the base, or on past it where the ray misses the planet.
    let (lo, hi) = shell.interval(8500.0, -1.0, far).unwrap();
    assert!((lo - 6500.0).abs() < 1e-3 && (hi - 8500.0).abs() < 1e-3);
    let (lo, hi) = shell.interval(8500.0, -0.05, far).unwrap();
    assert!(lo > 0.0 && lo < hi);
    let (_, through) = shell.interval(8500.0, -0.054, far).unwrap();
    assert!((centre_distance(10_000.0, -0.054, through) - EARTH - 3500.0).abs() < 1e-2);
    let (_, base) = shell.interval(8500.0, -0.06, far).unwrap();
    assert!((centre_distance(10_000.0, -0.06, base) - EARTH - 1500.0).abs() < 1e-2);
    assert!(shell.interval(8500.0, 0.1, far).is_none());
    // From inside it starts at the camera.
    assert_eq!(shell.interval(500.0, 0.2, far).unwrap().0, 0.0);
}

#[test]
fn a_large_planet_looks_flat_and_a_deep_layer_stays_flat() {
    let (flat, round) = (shell(0.0), shell(1.0e8));
    assert_eq!(flat.radius, 0.0);
    for mu in [1.0, 0.6, 0.3] {
        let (a, b) = (
            flat.interval(-1498.0, mu, 1.0e6).unwrap(),
            round.interval(-1498.0, mu, 1.0e6).unwrap(),
        );
        assert!((a.0 - b.0).abs() < 2.0 && (a.1 - b.1).abs() < 5.0);
    }
    let deep = CloudSettings {
        planet_radius: 1.0e6,
        base_altitude: -1.0e6,
        top_altitude: -0.99e6,
        ..Default::default()
    };
    assert_eq!(frame_with(deep, [0.0; 3], 0.0).shell().radius, 0.0);
}

#[test]
fn the_planet_hides_the_sun_later_at_altitude() {
    let settings = CloudSettings {
        planet_radius: EARTH as f32,
        ..Default::default()
    };
    let frame = frame_with(settings, [0.0; 3], 0.0);
    // The horizon of the layer's base dips by acos(R / (R + 1500)).
    let dip = (EARTH / (EARTH + 1500.0)).acos();
    assert_eq!(frame.sun_share(0.0, (-dip + 0.01).sin()), [1.0; 3]);
    assert_eq!(frame.sun_share(0.0, (-dip - 0.01).sin()), [0.0; 3]);
    let half = frame.sun_share(0.0, (-dip).sin())[0];
    assert!((half - 0.5).abs() < 1e-6, "{half}");
    // On the ground the same sun has set, and a flat layer is dark by then.
    assert_eq!(frame.sun_share(-1500.0, (-dip + 0.01).sin()), [0.0; 3]);
    let flat = frame_with(CloudSettings::default(), [0.0; 3], 0.0);
    assert_eq!(flat.sun_share(0.0, -0.001), [0.0; 3]);
    assert_eq!(flat.sun_share(0.0, 0.5), [1.0; 3]);
}

#[test]
fn an_atmosphere_reddens_the_light_of_a_low_sun_less_at_altitude() {
    let air = AtmosphereFrame::new(Default::default(), 2.0).unwrap();
    let frame = frame_with(CloudSettings::default(), [0.0, 2.0, 0.0], 0.0).in_atmosphere(air);
    assert_eq!(frame.shell().planet, 6_360_000.0, "the atmosphere's planet");
    let mu = 4.0f64.to_radians().sin();
    let (base, high) = (frame.sun_share(0.0, mu), frame.sun_share(10_000.0, mu));
    assert!(base[0] > base[1] && base[1] > base[2], "{base:?}");
    assert!((0..3).all(|k| high[k] > base[k]), "{high:?} vs {base:?}");
    let ground = air.medium();
    let ground = crate::atmosphere::sunlight(&ground, 0.0, [0.0, mu, 0.0], 0.00465);
    assert!((0..3).all(|k| base[k] > ground[k]));
}

#[test]
fn above_a_thin_atmosphere_only_rays_that_cross_it_lose_light() {
    let settings = crate::atmosphere::AtmosphereSettings {
        atmosphere_radius: 6_361_000.0,
        // A point sun: the planet hides no part of its disk here.
        sun_angular_diameter: 0.0,
        ..Default::default()
    };
    let air = AtmosphereFrame::new(settings, 2.0).unwrap();
    // The layer starts 500 m above the top of the air.
    let frame = frame_with(CloudSettings::default(), [0.0, 2.0, 0.0], 0.0).in_atmosphere(air);
    let share = |altitude: f64, tangent: f64| {
        let cosine = (EARTH + tangent) / (EARTH + altitude);
        frame.sun_share(altitude - 1500.0, -(1.0 - cosine * cosine).sqrt())
    };
    assert_eq!(frame.sun_share(0.0, 0.5), [1.0; 3], "a high sun");
    // Below the horizontal, passing 1 km above the air, then 500 m inside it.
    assert_eq!(share(8000.0, 2000.0), [1.0; 3]);
    let crossing = share(8000.0, 500.0);
    assert!(
        crossing[2] < 0.3 * crossing[0] && crossing[0] < 0.8,
        "{crossing:?}"
    );
    // The way through the air is the same from any altitude above it.
    let higher = share(20_000.0, 500.0);
    assert!(
        (0..3).all(|k| (higher[k] - crossing[k]).abs() < 1e-3),
        "{higher:?}"
    );
}

#[test]
fn controls_follow_the_atmosphere_of_the_same_view() {
    let air = AtmosphereControls::default();
    let controls = CloudControls::with_atmosphere(air.clone());
    let clouds = frame_with(CloudSettings::default(), [0.0, 2.0, 0.0], 0.0);
    controls.set(ViewId(1), Some(clouds)).unwrap();
    let radius = || {
        let frame = controls.visible(ViewId(1)).unwrap().unwrap();
        frame.shell().radius
    };
    assert_eq!(radius(), 0.0);
    let mut settings = crate::atmosphere::AtmosphereSettings::default();
    let set = |view, settings| {
        let frame = AtmosphereFrame::new(settings, 2.0).unwrap();
        air.set(ViewId(view), Some(frame)).unwrap();
    };
    set(2, settings);
    assert_eq!(radius(), 0.0, "another view's atmosphere");
    set(1, settings);
    assert_eq!(radius(), 6_361_500.0);
    settings.intensity = 0.0;
    set(1, settings);
    assert_eq!(radius(), 0.0, "an atmosphere that is off");
    // The stored frame is the host's, and invisible clouds are left out.
    assert_eq!(controls.get(ViewId(1)).unwrap(), Some(clouds));
    let mut none = clouds;
    none.settings.density = 0.0;
    controls.set(ViewId(1), Some(none)).unwrap();
    assert!(controls.visible(ViewId(1)).unwrap().is_none());
}
