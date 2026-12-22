//! Unit tests of the medium, the tables and the reference integrals.

use super::super::model::{BLOCKED_DEPTH, normalize, path_transmittance, sun_depth, sunlight};
use super::*;
use std::sync::LazyLock;

/// The tables of the default settings, shared by the tests of this module.
static EARTH: LazyLock<SkyModel> = LazyLock::new(|| SkyModel::new(&AtmosphereSettings::default()));

fn earth() -> Medium {
    Medium::new(&AtmosphereSettings::default())
}

fn sun_at(elevation_degrees: f64) -> [f64; 3] {
    let e = elevation_degrees.to_radians();
    [e.cos(), e.sin(), 0.0]
}

fn luma(c: Rgb) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

#[test]
fn height_formulation_matches_the_direct_radius_difference() {
    let m = earth();
    for altitude in [0.0, 1.7, 1500.0, 80_000.0] {
        for mu in [-0.0003, 0.0, 0.3, 1.0] {
            for t in [1.0, 750.0, 40_000.0] {
                let r0 = m.planet_radius + altitude;
                let horizontal = (1.0f64 - mu * mu).max(0.0).sqrt() * t;
                let vertical = r0 + mu * t;
                let direct =
                    (horizontal * horizontal + vertical * vertical).sqrt() - m.planet_radius;
                let u = altitude * (2.0 * m.planet_radius + altitude) + 2.0 * r0 * mu * t + t * t;
                assert!(
                    (m.height(u) - direct).abs() < 1e-3,
                    "a={altitude} mu={mu} t={t}: {} vs {direct}",
                    m.height(u)
                );
            }
        }
    }
}

#[test]
fn phase_functions_integrate_to_one_over_the_sphere() {
    for g in [-0.6, 0.0, 0.76, 0.95] {
        let steps = 200_000;
        let mut mie = 0.0;
        let mut rayleigh = 0.0;
        for i in 0..steps {
            let mu = -1.0 + 2.0 * (f64::from(i) + 0.5) / f64::from(steps);
            mie += mie_phase(mu, g) * 2.0 * PI * (2.0 / f64::from(steps));
            rayleigh += rayleigh_phase(mu) * 2.0 * PI * (2.0 / f64::from(steps));
        }
        assert!((mie - 1.0).abs() < 2e-3, "g={g}: {mie}");
        assert!((rayleigh - 1.0).abs() < 1e-4);
    }
    assert!(
        mie_phase(1.0, 0.8) > 10.0 * mie_phase(0.0, 0.8),
        "forward peak"
    );
}

#[test]
fn vertical_optical_depth_matches_the_exponential_integral() {
    // Rayleigh only: tau = beta * H * (1 - exp(-top / H)) straight up.
    let settings = AtmosphereSettings {
        mie_scattering: 0.0,
        mie_absorption: 0.0,
        ozone_absorption: [0.0; 3],
        ..Default::default()
    };
    let m = Medium::new(&settings);
    let analytic = |beta: f64| {
        let h = m.rayleigh_height;
        (-beta * h * (1.0 - (-m.thickness / h).exp())).exp()
    };
    let t = path_transmittance(&m, 0.0, [0.0, 1.0, 0.0], m.thickness, 20_000);
    for (k, (&transmitted, &beta)) in t.iter().zip(&m.rayleigh).enumerate() {
        let expected = analytic(beta);
        assert!(
            (transmitted - expected).abs() < 2e-4,
            "channel {k}: {transmitted} vs {expected}"
        );
    }
    // The renderer's own sun-ray integral agrees at the zenith sun.
    let renderer = sun_depth(&m, 0.0, m.planet_radius);
    for (depth, &beta) in renderer.iter().zip(&m.rayleigh) {
        assert!(((-depth).exp() - analytic(beta)).abs() < 5e-3);
    }
}

#[test]
fn transmittance_is_monotonic_in_path_length_and_bluer_light_is_removed_first() {
    let m = earth();
    let dir = normalize([1.0, 0.05, 0.0]);
    let mut previous = [1.0; 3];
    for distance in [10.0, 100.0, 1_000.0, 10_000.0, 100_000.0, 400_000.0] {
        let t = path_transmittance(&m, 100.0, dir, distance, 4000);
        for k in 0..3 {
            assert!(t[k] <= previous[k] + 1e-12, "{distance} m channel {k}");
            assert!((0.0..=1.0).contains(&t[k]));
        }
        previous = t;
    }
    let long = path_transmittance(&m, 100.0, dir, 200_000.0, 4000);
    assert!(long[0] > long[1] && long[1] > long[2], "{long:?}");
    // No medium, no extinction.
    let clear = Medium::new(&AtmosphereSettings {
        rayleigh_scattering: [0.0; 3],
        mie_scattering: 0.0,
        mie_absorption: 0.0,
        ozone_absorption: [0.0; 3],
        ..Default::default()
    });
    assert_eq!(path_transmittance(&clear, 0.0, dir, 1e6, 100), [1.0; 3]);
}

#[test]
fn interval_finds_atmosphere_and_planet() {
    let m = earth();
    let (start, end, ground) = interval(&m, 0.0, 1.0);
    assert_eq!(start, 0.0);
    assert!((end - m.thickness).abs() < 1.0);
    assert!(ground.is_none());
    // Straight down from 1 km hits the ground after 1 km.
    let (_, _, ground) = interval(&m, 1000.0, -1.0);
    assert!((ground.unwrap() - 1000.0).abs() < 1e-3);
    // A grazing ray above the horizon never hits the planet; below it does.
    assert!(interval(&m, 1000.0, 0.0).2.is_none());
    assert!(interval(&m, 1000.0, -0.2).2.is_some());
    // From space: a ray aimed at the planet enters the atmosphere first.
    let (start, end, ground) = interval(&m, 400_000.0, -1.0);
    assert!((start - 300_000.0).abs() < 1.0, "{start}");
    assert!(end > start && (ground.unwrap() - 400_000.0).abs() < 1e-2);
    // A ray that misses the shell entirely has an empty interval.
    let (start, end, _) = interval(&m, 400_000.0, 0.0);
    assert!(end <= start);
}

#[test]
fn planet_blocks_the_sun_below_the_horizon() {
    let m = earth();
    let up = m.planet_radius;
    assert!(sun_depth(&m, 0.0, -0.1 * up)[0] >= BLOCKED_DEPTH);
    assert!(sun_depth(&m, 0.0, 0.1 * up)[0] < 10.0);
    // High above the surface the sun stays visible past the local horizon.
    let h = 90_000.0;
    let ps = -0.05 * (up + h);
    assert!(sun_depth(&m, h, ps)[0] < BLOCKED_DEPTH);
}

#[test]
fn noon_zenith_is_bluer_than_the_horizon() {
    let m = &*EARTH;
    let e = [1.0; 3];
    let sun = sun_at(80.0);
    let zenith = sky_radiance(m, 2.0, [0.0, 1.0, 0.0], sun, e, 0.0);
    let horizon = sky_radiance(m, 2.0, normalize([0.0, 0.02, 1.0]), sun, e, 0.0);
    let blue = |c: Rgb| c[2] / c[0];
    assert!(
        blue(zenith) > 1.2 * blue(horizon),
        "{zenith:?} vs {horizon:?}"
    );
    assert!(luma(horizon) > luma(zenith) * 0.9, "the horizon is hazier");
}

#[test]
fn low_sun_reddens_the_horizon_toward_the_sun() {
    let m = &*EARTH;
    let e = [1.0; 3];
    let sun = sun_at(2.0);
    let toward = sky_radiance(m, 2.0, normalize([1.0, 0.03, 0.0]), sun, e, 0.0);
    let away = sky_radiance(m, 2.0, normalize([-1.0, 0.03, 0.0]), sun, e, 0.0);
    let noon = sky_radiance(m, 2.0, normalize([1.0, 0.03, 0.0]), sun_at(70.0), e, 0.0);
    let red = |c: Rgb| c[0] / c[2];
    assert!(red(toward) > 2.0 * red(noon), "{toward:?} vs {noon:?}");
    assert!(red(toward) > red(away), "{toward:?} vs {away:?}");
}

#[test]
fn mie_forward_peak_brightens_the_sky_around_the_sun() {
    let m = &*EARTH;
    let sun = sun_at(40.0);
    let e = [1.0; 3];
    let near = normalize([sun[0], sun[1] + 0.06, 0.0]);
    let far = normalize([sun[0], sun[1] + 0.9, 0.0]);
    assert!(
        luma(sky_radiance(m, 2.0, near, sun, e, 0.0))
            > 1.5 * luma(sky_radiance(m, 2.0, far, sun, e, 0.0))
    );
}

#[test]
fn sun_disk_is_far_brighter_than_the_sky_and_carries_the_irradiance() {
    let m = &*EARTH;
    let sun = sun_at(45.0);
    let radius = 0.00465;
    let e = [3.0; 3];
    let disk = sky_radiance(m, 2.0, sun, sun, e, radius);
    let beside = sky_radiance(
        m,
        2.0,
        normalize([sun[0], sun[1] + 0.05, 0.0]),
        sun,
        e,
        radius,
    );
    assert!(luma(disk) > 100.0 * luma(beside));
    // Integrating the disk radiance over its solid angle returns the
    // attenuated irradiance (the soft limb is normalised).
    let sky_only = sky_radiance(m, 2.0, sun, sun, e, 0.0);
    let exit = interval(m.medium(), 2.0, sun[1]).1;
    let t = path_transmittance(m.medium(), 2.0, sun, exit, 20_000);
    let steps = 4000;
    let mut flux = 0.0;
    for i in 0..steps {
        let angle = (f64::from(i) + 0.5) / f64::from(steps) * radius * 1.2;
        // A direction `angle` away from the sun, in the sun/up plane.
        let (s, c) = angle.sin_cos();
        let up = [-sun[1], sun[0], 0.0];
        let dir = [sun[0] * c + up[0] * s, sun[1] * c + up[1] * s, 0.0];
        let l = sky_radiance(m, 2.0, dir, sun, e, radius)[0]
            - sky_radiance(m, 2.0, dir, sun, e, 0.0)[0];
        flux += l * 2.0 * PI * angle.sin() * (radius * 1.2 / f64::from(steps));
    }
    assert!(
        (flux - 3.0 * t[0]).abs() < 0.04 * 3.0 * t[0],
        "disk flux {flux} vs attenuated irradiance {}",
        3.0 * t[0]
    );
    assert!(sky_only[0] < disk[0] * 0.01);
    // Without a disk radius there is no disk.
    let none = sky_radiance(m, 2.0, sun, sun, e, 0.0);
    assert!(luma(none) < luma(disk) * 0.01);
}

#[test]
fn ground_albedo_and_density_scale_the_result() {
    let m = &*EARTH;
    let sun = sun_at(50.0);
    let e = [1.0; 3];
    let down = normalize([1.0, -0.4, 0.0]);
    let bright = SkyModel::new(&AtmosphereSettings {
        ground_albedo: [0.9; 3],
        ..Default::default()
    });
    let dark = SkyModel::new(&AtmosphereSettings {
        ground_albedo: [0.0; 3],
        ..Default::default()
    });
    assert!(
        luma(sky_radiance(&bright, 2.0, down, sun, e, 0.0))
            > 1.5 * luma(sky_radiance(&dark, 2.0, down, sun, e, 0.0))
    );
    let thick = SkyModel::new(&AtmosphereSettings {
        rayleigh_scattering: [5.802e-6 * 3.0, 13.558e-6 * 3.0, 33.1e-6 * 3.0],
        ..Default::default()
    });
    let up = normalize([0.0, 0.5, 1.0]);
    let (a, b) = (
        sky_radiance(m, 2.0, up, sun, e, 0.0),
        sky_radiance(&thick, 2.0, up, sun, e, 0.0),
    );
    assert!(
        luma(b) > 1.4 * luma(a) && b[2] > a[2] && b[0] > 2.0 * a[0],
        "denser Rayleigh scatters more: {a:?} vs {b:?}"
    );
    // No sun, no sky.
    assert_eq!(sky_radiance(m, 2.0, up, sun, [0.0; 3], 0.0), [0.0; 3]);
}

#[test]
fn aerial_perspective_grows_with_distance_and_stays_bounded() {
    let m = &*EARTH;
    let sun = sun_at(40.0);
    let e = [1.0; 3];
    let dir = normalize([0.0, 0.0, 1.0]);
    let mut previous_scatter = 0.0;
    let mut previous_t = [1.0; 3];
    for distance in [100.0, 1_000.0, 10_000.0, 60_000.0, 300_000.0] {
        let (scatter, t) = aerial(m, 10.0, dir, sun, e, distance);
        assert!(luma(scatter) >= previous_scatter, "{distance}");
        for k in 0..3 {
            assert!(t[k] <= previous_t[k] + 1e-12 && (0.0..=1.0).contains(&t[k]));
        }
        previous_scatter = luma(scatter);
        previous_t = t;
    }
    // Zero distance leaves the scene untouched.
    assert_eq!(aerial(m, 10.0, dir, sun, e, 0.0), ([0.0; 3], [1.0; 3]));
    // A very long path converges toward the sky colour at that direction.
    let (scatter, _) = aerial(m, 10.0, dir, sun, e, 1.0e7);
    let sky = sky_radiance(m, 10.0, dir, sun, e, 0.0);
    for k in 0..3 {
        assert!(
            (scatter[k] - sky[k]).abs() < sky[k] * 0.06,
            "{scatter:?} vs {sky:?}"
        );
    }
}

#[test]
fn the_transmittance_table_matches_a_fine_direct_integral() {
    let m = EARTH.medium();
    for altitude in [0.0, 2.0, 900.0, 7_000.0, 40_000.0, 99_000.0] {
        let r = m.planet_radius + altitude;
        // From just above the horizon to straight up.
        let horizon = -m.horizon_distance(altitude) / r;
        for step in 1..=20 {
            let mu = horizon + (1.0 - horizon) * (f64::from(step) / 20.0).powi(3);
            let dir = [(1.0 - mu * mu).max(0.0).sqrt(), mu, 0.0];
            let exit = interval(m, altitude, mu).1;
            let fine = path_transmittance(m, altitude, dir, exit, 4000);
            let read = EARTH.transmittance(altitude, r * mu);
            for k in 0..3 {
                assert!(
                    (read[k] - fine[k]).abs() < 0.01,
                    "{altitude} m, mu {mu}: {read:?} vs {fine:?}"
                );
            }
        }
    }
    let texels = EARTH.transmittance_texels();
    assert_eq!(texels.len(), 256 * 64);
    assert!(texels.iter().flatten().all(|v| (0.0..=1.0).contains(v)));
    assert_eq!(EARTH.sun_transmittance(0.0, -1.0), [0.0; 3], "blocked");
}

#[test]
fn multiple_scattering_adds_light_that_the_ground_and_the_medium_supply() {
    let up = |m: &SkyModel| m.multi_scattering(0.0, 0.7);
    let black = SkyModel::new(&AtmosphereSettings {
        ground_albedo: [0.0; 3],
        ..Default::default()
    });
    let white = SkyModel::new(&AtmosphereSettings {
        ground_albedo: [1.0; 3],
        ..Default::default()
    });
    for k in 0..3 {
        assert!(0.0 < up(&black)[k] && up(&black)[k] < up(&EARTH)[k]);
        assert!(up(&EARTH)[k] < up(&white)[k]);
    }
    // It lights the air after sunset, less and less.
    let after = |mu: f64| luma(EARTH.multi_scattering(10_000.0, mu));
    assert!(after(-0.03) > 0.0 && after(-0.03) < 0.5 * after(0.2));
    // Nothing scatters without a medium: only light off the ground is left, and
    // the sky, which needs air to scatter it, stays black.
    let empty = SkyModel::new(&AtmosphereSettings {
        rayleigh_scattering: [0.0; 3],
        mie_scattering: 0.0,
        mie_absorption: 0.0,
        ozone_absorption: [0.0; 3],
        ..Default::default()
    });
    let sky = sky_radiance(&empty, 2.0, [0.0, 1.0, 0.0], sun_at(40.0), [1.0; 3], 0.0);
    assert_eq!(sky, [0.0; 3]);
}

#[test]
fn all_scattering_orders_brighten_the_day_and_the_twilight() {
    let single = SkyModel {
        multi_scattering: vec![[0.0; 3]; EARTH.multi_scattering.len()],
        ..EARTH.clone()
    };
    let up = [0.0, 1.0, 0.0];
    for (elevation, least, most) in [(45.0, 1.3, 1.8), (2.0, 1.1, 1.6), (-3.0, 1.05, 1.6)] {
        let zenith =
            |m: &SkyModel| luma(sky_radiance(m, 2.0, up, sun_at(elevation), [1.0; 3], 0.0));
        let gain = zenith(&EARTH) / zenith(&single);
        assert!((least..most).contains(&gain), "{elevation} degrees: {gain}");
    }
}

#[test]
fn extreme_media_keep_every_table_finite() {
    let dense = [super::super::MAX_COEFFICIENT; 3];
    let conservative = AtmosphereSettings {
        rayleigh_scattering: dense,
        rayleigh_scale_height: 1.0e6,
        mie_scattering: dense[0],
        mie_absorption: 0.0,
        mie_scale_height: 1.0e6,
        ozone_absorption: [0.0; 3],
        ground_albedo: [1.0; 3],
        ..Default::default()
    };
    let shell = |planet_radius: f32, thickness: f32| AtmosphereSettings {
        planet_radius,
        atmosphere_radius: planet_radius + thickness,
        ..Default::default()
    };
    let thin = AtmosphereSettings {
        rayleigh_scale_height: 1.0,
        mie_scale_height: 1.0,
        ozone_center_height: 0.0,
        ozone_width: 1.0,
        ..Default::default()
    };
    for settings in [
        conservative,
        thin,
        shell(1.0e3, 100.0),
        shell(1.0e3, 1.0e7),
        shell(1.0e8, 104.0),
        shell(1.0e8, 1.0e7),
    ] {
        settings.validate().unwrap();
        let model = SkyModel::new(&settings);
        let texels = model.transmittance.iter().chain(&model.multi_scattering);
        assert!(
            texels.flatten().all(|v| v.is_finite() && *v >= 0.0),
            "{settings:?}"
        );
    }
}

#[test]
fn sunlight_on_surfaces_reddens_toward_the_horizon_and_fades_with_the_disk() {
    let m = EARTH.medium();
    let radius = 0.00465;
    let at = |elevation: f64| sunlight(m, 0.0, sun_at(elevation), radius);
    let mut previous = at(90.0);
    assert!(previous[0] > 0.9 && previous[2] > 0.7, "{previous:?}");
    for elevation in [40.0, 10.0, 4.0, 1.0, 0.4] {
        let now = at(elevation);
        for k in 0..3 {
            assert!(now[k] < previous[k], "{elevation}: {now:?}");
        }
        assert!(now[0] / now[2] > previous[0] / previous[2], "{elevation}");
        previous = now;
    }
    // Half the disk is above the horizon at zero elevation, none below it.
    let set = sunlight(m, 0.0, sun_at(0.0), 0.0);
    assert!((at(0.0)[0] / set[0] - 0.5).abs() < 1e-6);
    assert_eq!(at(-0.3), [0.0; 3]);
    assert_eq!(sunlight(m, 0.0, sun_at(-0.01), 0.0), [0.0; 3]);
    // It matches the table, and the horizon drops with altitude.
    let table = EARTH.transmittance(0.0, m.planet_radius * sun_at(10.0)[1]);
    assert!((0..3).all(|k| (at(10.0)[k] - table[k]).abs() < 0.01));
    assert!(sunlight(m, 10_000.0, sun_at(-2.0), radius)[0] > 0.0);
    // Space: full light away from the planet, none behind it.
    assert_eq!(sunlight(m, 4.0e5, sun_at(20.0), radius), [1.0; 3]);
    assert_eq!(sunlight(m, 4.0e5, sun_at(-60.0), radius), [0.0; 3]);
}
