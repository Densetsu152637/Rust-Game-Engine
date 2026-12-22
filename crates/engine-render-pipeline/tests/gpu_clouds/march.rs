//! Density, coverage, noise and the sun in a flat layer.

use super::rig::*;

#[test]
#[ignore = "requires a GPU adapter"]
fn a_constant_slab_matches_the_closed_form_transmittance() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let wall = [0.5f32; 3];
    let mut centre = Vec::new();
    for (density, pitch) in [
        (0.002f32, 0.6f32),
        (0.005, 0.6),
        (0.01, 0.6),
        (0.005, 0.9),
        (0.005, 1.3),
    ] {
        let mut shot = Shot::new(1);
        shot.pitch = pitch;
        shot.settings = Some(CloudSettings { density, ..slab() });
        rig.wall_at(&shot, wall, BEYOND);
        let image = rig.render(&shot)?;
        for (x, y) in SAMPLES {
            let dir = shot.dir(x, y);
            let want = 0.5 * slab_transmittance(f64::from(density), 200.0, dir[1]);
            let what = format!("slab density {density} pitch {pitch} pixel ({x},{y})");
            if want > 0.5 * OPAQUE {
                assert_close(rgb(image.pixel(x, y)), [want; 3], 0.015, &what);
            } else {
                // The march stops at the cutoff: nearly opaque stays nearly
                // opaque, within one step of the early exit.
                assert!(rgb(image.pixel(x, y))[0] < 0.5 * 2.0 * OPAQUE, "{what}");
            }
        }
        if pitch == 0.6 {
            centre.push(rgb(image.pixel(32, 18))[0]);
        }
    }
    assert!(
        centre[0] > centre[1] && centre[1] > centre[2],
        "more density, lower transmittance: {centre:?}"
    );
    // A camera inside the layer sees a shorter path through it.
    let mut inside = Shot::new(2);
    inside.camera[1] = 200.0;
    rig.wall_at(&inside, wall, BEYOND);
    let image = rig.render(&inside)?;
    let dir = inside.dir(32, 18);
    // The remaining path above 200 m: half the thickness, with the lower
    // half of the profile missing: integrate the CPU march instead.
    let want = composite(
        &inside.frame(),
        dir,
        Some(inside.wall_distance(32, 18, BEYOND)),
        [0.5; 3],
        None,
        [0.0; 3],
    );
    assert_close(rgb(image.pixel(32, 18)), want, 0.015, "camera in layer");
    assert!(want[0] > 0.5 * slab_transmittance(0.005, 200.0, dir[1]));
    // A camera above the layer looking down sees it from the top.
    let mut above = Shot::new(3);
    above.camera[1] = 500.0;
    above.pitch = -0.6;
    rig.wall_at(&above, wall, BEYOND);
    let image = rig.render(&above)?;
    let want = 0.5 * slab_transmittance(0.005, 200.0, above.dir(32, 18)[1]);
    assert_close(
        rgb(image.pixel(32, 18)),
        [want; 3],
        0.015,
        "camera above the layer",
    );
    // Looking away from the layer shows the plain wall.
    let mut away = Shot::new(4);
    away.pitch = -0.4;
    rig.wall_at(&away, wall, BEYOND);
    assert_close(
        rgb(rig.render(&away)?.pixel(32, 18)),
        [0.5; 3],
        0.0005,
        "no layer along the ray",
    );
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn coverage_and_noise_match_the_cpu_march_and_lower_the_transmittance() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let wall = [0.5f32; 3];
    let mut means = Vec::new();
    for coverage in [0.3f32, 0.6, 0.9] {
        let mut shot = Shot::new(5);
        shot.settings = Some(CloudSettings {
            coverage,
            ..lumpy()
        });
        rig.wall_at(&shot, wall, BEYOND);
        let image = rig.render(&shot)?;
        for (x, y) in SAMPLES {
            assert_close(
                rgb(image.pixel(x, y)),
                shot.expected(x, y, wall.map(f64::from), Some(BEYOND)),
                0.04,
                &format!("coverage {coverage} pixel ({x},{y})"),
            );
        }
        means.push(mean_luma(&image));
    }
    assert!(
        means[0] > means[1] && means[1] > means[2],
        "more coverage, lower transmittance: {means:?}"
    );
    // No coverage: the plain wall.
    let mut none = Shot::new(5);
    none.settings = Some(CloudSettings {
        coverage: 0.0,
        ..lumpy()
    });
    let image = rig.render(&none)?;
    assert!(
        image.pixels.iter().all(|p| rgb(*p) == wall.map(f64::from)),
        "zero coverage changes nothing"
    );
    // The noise shows: a lumpy layer is far rougher across a row than a
    // uniform one of the same mean density, and another seed is another sky.
    let mut shot = Shot::new(5);
    shot.settings = Some(lumpy());
    let lumps = rig.render(&shot)?;
    shot.settings = Some(CloudSettings {
        noise_amount: 0.0,
        ..lumpy()
    });
    let flat = rig.render(&shot)?;
    let roughness = |image: &HdrImage| {
        let row: Vec<f64> = (0..65).map(|x| rgb(image.pixel(x, 18))[0]).collect();
        row.windows(3)
            .map(|w| (w[0] - 2.0 * w[1] + w[2]).abs())
            .sum::<f64>()
            / 63.0
    };
    assert!(roughness(&lumps) > 3.0 * roughness(&flat) + 1e-4);
    shot.settings = Some(CloudSettings {
        noise_seed: 6,
        ..lumpy()
    });
    assert!(max_difference(&lumps, &rig.render(&shot)?) > 0.01);
    // Octaves add detail.
    shot.settings = Some(CloudSettings {
        noise_octaves: 4,
        ..lumpy()
    });
    let detailed = rig.render(&shot)?;
    assert!(max_difference(&lumps, &detailed) > 0.01);
    assert_close(
        rgb(detailed.pixel(32, 18)),
        {
            let mut s = shot.clone();
            s.settings = Some(CloudSettings {
                noise_octaves: 4,
                ..lumpy()
            });
            s.expected(32, 18, wall.map(f64::from), Some(BEYOND))
        },
        0.04,
        "four octaves",
    );
    // A camera far from the origin and a long time still match the CPU
    // reference of the same absolute frame.
    let mut distant = Shot::new(5);
    distant.settings = Some(CloudSettings {
        wind: [3.0, 0.0, -2.0],
        ..lumpy()
    });
    distant.origin = [3.0e9, 0.0, -7.0e9];
    distant.time = 123_456.0;
    rig.wall_at(&distant, wall, BEYOND);
    let image = rig.render(&distant)?;
    for (x, y) in SAMPLES {
        assert_close(
            rgb(image.pixel(x, y)),
            distant.expected(x, y, wall.map(f64::from), Some(BEYOND)),
            0.04,
            &format!("distant pixel ({x},{y})"),
        );
    }
    // Altitude is absolute: a floating origin that carries the layer's height
    // is the same sky.
    let mut high = Shot::new(5);
    high.settings = Some(CloudSettings {
        base_altitude: 5100.0,
        top_altitude: 5300.0,
        ..lumpy()
    });
    high.camera[1] = 2.0;
    high.origin = [0.0, 5000.0, 0.0];
    rig.wall_at(&high, wall, BEYOND);
    let shifted = rig.render(&high)?;
    for (x, y) in SAMPLES {
        assert_close(
            rgb(shifted.pixel(x, y)),
            high.expected(x, y, wall.map(f64::from), Some(BEYOND)),
            0.04,
            &format!("high layer pixel ({x},{y})"),
        );
    }
    Ok(())
}

// -- sun -------------------------------------------------------------------

#[test]
#[ignore = "requires a GPU adapter"]
fn sunlight_scatters_forward_and_follows_the_sun() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let settings = CloudSettings {
        density: 0.004,
        anisotropy: 0.7,
        ..slab()
    };
    let mut shot = Shot::new(6);
    shot.settings = Some(settings);
    shot.sun = true;
    rig.set_wall(None);

    // The sun ahead of the camera (the view looks 0.6 rad up toward -z), then
    // behind it.
    shot.sun_azimuth = 0.0;
    shot.sun_elevation = 34.0;
    let toward = rig.render(&shot)?;
    shot.sun_azimuth = 180.0;
    let away = rig.render(&shot)?;
    let (a, b) = (rgb(toward.pixel(32, 18)), rgb(away.pixel(32, 18)));
    assert!(
        luma(a) > 1.5 * luma(b) && luma(b) > 0.0,
        "silver lining: toward {a:?}, away {b:?}"
    );
    for (name, sun_azimuth, image) in [("toward", 0.0, &toward), ("away", 180.0, &away)] {
        let shot = Shot {
            sun_azimuth,
            ..shot.clone()
        };
        for (x, y) in SAMPLES {
            assert_close(
                rgb(image.pixel(x, y)),
                shot.expected(x, y, [0.0; 3], None),
                0.04,
                &format!("sun {name} pixel ({x},{y})"),
            );
        }
    }

    // A sun to the right brightens the right of the image, to the left the
    // left.
    let column = |image: &HdrImage, x: u32| luma(rgb(image.pixel(x, 18)));
    shot.sun_azimuth = 50.0;
    shot.sun_elevation = 34.0;
    let right = rig.render(&shot)?;
    shot.sun_azimuth = -50.0;
    let left = rig.render(&shot)?;
    assert!(column(&right, 60) > 1.2 * column(&right, 4));
    assert!(column(&left, 4) > 1.2 * column(&left, 60));
    for x in [4, 20, 32, 44, 60] {
        let (r, l) = (column(&right, x), column(&left, 64 - x));
        assert!(
            (r - l).abs() < 0.02 * r + 5e-4,
            "mirror at column {x}: {r} vs {l}"
        );
    }

    // Raising and lowering the sun changes the image, in the reference's way;
    // below the horizon plane there is no sun term at all.
    shot.sun_azimuth = 0.0;
    let mut previous = luma(a);
    for elevation in [60.0f32, 85.0] {
        shot.sun_elevation = elevation;
        let image = rig.render(&shot)?;
        assert_close(
            rgb(image.pixel(32, 18)),
            shot.expected(32, 18, [0.0; 3], None),
            0.04,
            &format!("sun elevation {elevation}"),
        );
        let now = luma(rgb(image.pixel(32, 18)));
        assert!(now < previous, "leaving the view direction dims the cloud");
        previous = now;
    }
    shot.sun_elevation = -20.0;
    assert!(
        rig.render(&shot)?.pixels.iter().all(|p| p[..3] == [0.0; 3]),
        "the sun below the horizon plane lights nothing"
    );
    // The intensity multiplier scales the sun term; no light, no sun term.
    shot.sun_elevation = 34.0;
    shot.settings = Some(CloudSettings {
        sun_intensity: 2.0,
        ..settings
    });
    assert_close(
        rgb(rig.render(&shot)?.pixel(32, 18)),
        a.map(|v| v * 2.0),
        0.04,
        "2x sun",
    );
    shot.sun = false;
    assert!(rig.render(&shot)?.pixels.iter().all(|p| p[..3] == [0.0; 3]));
    // Ambient light alone lights the layer and the albedo tints it.
    shot.ambient = 0.3;
    shot.settings = Some(CloudSettings {
        albedo: [1.0, 0.5, 0.25],
        ..settings
    });
    let image = rig.render(&shot)?;
    assert_close(
        rgb(image.pixel(32, 18)),
        shot.expected(32, 18, [0.0; 3], None),
        0.04,
        "ambient",
    );
    let c = rgb(image.pixel(32, 18));
    assert!(c[0] > 1.8 * c[1] && c[1] > 1.8 * c[2] && c[2] > 0.0);
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn self_shadowing_makes_the_base_darker_than_the_top() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let settings = CloudSettings {
        density: 0.01,
        light_distance: 300.0,
        ..slab()
    };
    let mut up = Shot::new(7);
    up.settings = Some(settings);
    up.sun = true;
    up.sun_elevation = 50.0;
    up.sun_azimuth = 180.0;
    rig.set_wall(None);
    // From below the camera sees the base: its samples look at the sun
    // through the cloud above them.
    let below = rig.render(&up)?;
    // From above it sees the sunlit top.
    let mut down = up.clone();
    down.camera[1] = 500.0;
    down.pitch = -0.6;
    let above = rig.render(&down)?;
    for (x, y) in SAMPLES {
        assert_close(
            rgb(below.pixel(x, y)),
            up.expected(x, y, [0.0; 3], None),
            0.04,
            &format!("base pixel ({x},{y})"),
        );
        assert_close(
            rgb(above.pixel(x, y)),
            down.expected(x, y, [0.0; 3], None),
            0.04,
            &format!("top pixel ({x},{y})"),
        );
    }
    let (b, t) = (
        luma(rgb(below.pixel(32, 18))),
        luma(rgb(above.pixel(32, 18))),
    );
    assert!(
        t > 1.5 * b && b > 0.0,
        "the sunlit top is brighter than the shadowed base: {t} vs {b}"
    );
    // A longer light march sees more of the cloud above and darkens the base.
    let mut deep = up.clone();
    deep.settings = Some(CloudSettings {
        light_distance: 40.0,
        ..settings
    });
    let shallow = luma(rgb(rig.render(&deep)?.pixel(32, 18)));
    assert!(
        shallow > b,
        "a short light march misses the shadow: {shallow} vs {b}"
    );
    // Without multiple scattering the interior is darker.
    let mut single = up.clone();
    single.settings = Some(CloudSettings {
        multiple_scattering: false,
        ..settings
    });
    let s = rig.render(&single)?;
    assert!(luma(rgb(s.pixel(32, 18))) < b);
    assert_close(
        rgb(s.pixel(32, 18)),
        single.expected(32, 18, [0.0; 3], None),
        0.04,
        "single scattering",
    );
    Ok(())
}
