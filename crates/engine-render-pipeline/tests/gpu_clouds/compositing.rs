//! Depth, the sky and the other scattering passes, wind, lifetime and jitter.

use super::rig::*;

#[test]
#[ignore = "requires a GPU adapter"]
fn geometry_occludes_the_clouds_and_clouds_cover_distant_geometry() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let settings = CloudSettings {
        density: 0.01,
        ..slab()
    };
    let mut shot = Shot::new(8);
    shot.settings = Some(settings);
    shot.ambient = 0.5;
    let wall = [0.2, 0.4, 0.6];
    // A wall nearer than the layer entry (>= 100 m / 0.9 = ~110 m): unchanged.
    rig.wall_at(&shot, wall, 60.0);
    let near = rig.render(&shot)?;
    for (x, y) in SAMPLES {
        assert_close(
            rgb(near.pixel(x, y)),
            wall.map(f64::from),
            0.0005,
            &format!("near wall pixel ({x},{y})"),
        );
    }
    // A wall beyond the layer is covered by it and matches the reference.
    rig.wall_at(&shot, wall, BEYOND);
    let far = rig.render(&shot)?;
    for (x, y) in SAMPLES {
        assert_close(
            rgb(far.pixel(x, y)),
            shot.expected(x, y, wall.map(f64::from), Some(BEYOND)),
            0.03,
            &format!("far wall pixel ({x},{y})"),
        );
    }
    assert!(mean_luma(&far) != mean_luma(&near));
    // A wall inside the layer cuts the march short: between the two.
    rig.wall_at(&shot, wall, 220.0);
    let inside = rig.render(&shot)?;
    for (x, y) in SAMPLES {
        assert_close(
            rgb(inside.pixel(x, y)),
            shot.expected(x, y, wall.map(f64::from), Some(220.0)),
            0.03,
            &format!("inside wall pixel ({x},{y})"),
        );
    }
    let (n, i, f) = (
        rgb(near.pixel(32, 18))[0],
        rgb(inside.pixel(32, 18))[0],
        rgb(far.pixel(32, 18))[0],
    );
    assert!(
        (n - i).abs() > 0.001 && (i - f).abs() > 0.001,
        "partial coverage differs from none and from full: {n} {i} {f}"
    );
    // The clouds on the sky: no wall, black sky, the ambient light only.
    rig.set_wall(None);
    let sky = rig.render(&shot)?;
    assert_close(
        rgb(sky.pixel(32, 18)),
        shot.expected(32, 18, [0.0; 3], None),
        0.03,
        "sky pixel",
    );
    assert!(luma(rgb(sky.pixel(32, 18))) > 0.05);
    // Rays that never meet the layer (looking down) stay black.
    let mut down = shot.clone();
    down.pitch = -0.8;
    assert!(rig.render(&down)?.pixels.iter().all(|p| p[..3] == [0.0; 3]));
    Ok(())
}

/// The atmosphere sky and the aerial perspective are already in the scene
/// colour when the clouds are composited, and the fog is applied over the
/// clouds afterwards.
#[test]
#[ignore = "requires a GPU adapter"]
fn clouds_composite_over_sky_and_aerial_perspective_and_under_fog() -> Result<()> {
    let mut rig = Rig::new(true, true)?;
    let settings = CloudSettings {
        density: 0.008,
        ..lumpy()
    };
    let mut shot = Shot::new(9);
    shot.settings = Some(settings);
    shot.sun = true;
    shot.atmosphere = true;
    shot.ambient = 0.2;
    let wall = [0.4, 0.4, 0.4];
    for (label, z) in [("sky", None), ("far wall", Some(BEYOND))] {
        match z {
            Some(z) => rig.wall_at(&shot, wall, z),
            None => rig.set_wall(None),
        }
        // The atmosphere alone: sky radiance or aerial-perspective geometry.
        let mut plain = shot.clone();
        plain.clouds = false;
        let backdrop = rig.render(&plain)?;
        let with_clouds = rig.render(&shot)?;
        let mut sensitive = 0;
        for (x, y) in SAMPLES {
            let scene = rgb(backdrop.pixel(x, y));
            assert!(luma(scene) > 0.0, "{label}: the backdrop is lit");
            assert_close(
                rgb(with_clouds.pixel(x, y)),
                shot.expected(x, y, scene, z),
                0.04,
                &format!("{label} over atmosphere pixel ({x},{y})"),
            );
            // The clouds change the backdrop pixel.
            if misses(rgb(with_clouds.pixel(x, y)), scene, 0.04) {
                sensitive += 1;
            }
        }
        assert!(sensitive >= 3, "{label}: clouds visibly cover the backdrop");

        // Fog afterwards: the fogged result is the fog formula applied to the
        // cloud-composited pixel, not the clouds applied to fogged geometry.
        let mut fogged_shot = shot.clone();
        fogged_shot.fog = Some(FogSettings {
            density: 0.002,
            height_falloff: 0.0,
            albedo: [0.9; 3],
            anisotropy: 0.0,
            sky_distance: 3000.0,
            ..Default::default()
        });
        let foggy = rig.render(&fogged_shot)?;
        let mut differs = 0;
        for (x, y) in SAMPLES {
            let fog_distance = match z {
                Some(z) => shot.wall_distance(x, y, z),
                None => 3000.0,
            };
            let after = fogged(
                &fogged_shot.fog_frame(),
                shot.dir(x, y),
                fog_distance,
                rgb(with_clouds.pixel(x, y)),
                shot.sun_light(),
                [0.2; 3],
            );
            assert_close(
                rgb(foggy.pixel(x, y)),
                after,
                0.03,
                &format!("{label} fog over clouds pixel ({x},{y})"),
            );
            // The opposite order (fog first, clouds on top) is a different
            // image.
            let before = shot.expected(
                x,
                y,
                fogged(
                    &fogged_shot.fog_frame(),
                    shot.dir(x, y),
                    fog_distance,
                    rgb(backdrop.pixel(x, y)),
                    shot.sun_light(),
                    [0.2; 3],
                ),
                z,
            );
            if misses(before, after, 0.03) {
                differs += 1;
            }
        }
        assert!(differs >= 2, "{label}: the order is observable ({differs})");
    }
    Ok(())
}

// -- wind ------------------------------------------------------------------

/// Sum of squared differences between two rows with `b` shifted right by `s`.
fn shifted_error(a: &[f64], b: &[f64], s: i32) -> f64 {
    let n = a.len() as i32;
    let (lo, hi) = (s.max(0) + 12, n + s.min(0) - 12);
    (lo..hi)
        .map(|x| (a[x as usize] - b[(x - s) as usize]).powi(2))
        .sum::<f64>()
        / f64::from(hi - lo)
}

#[test]
#[ignore = "requires a GPU adapter"]
fn wind_advects_the_clouds_with_the_scene_clock() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let wall = [0.5f32; 3];
    let wind = [40.0f32, 0.0, 0.0];
    let lumps = || CloudSettings {
        noise_octaves: 2,
        ..lumpy()
    };
    let mut shot = Shot::new(10);
    shot.settings = Some(CloudSettings { wind, ..lumps() });
    rig.wall_at(&shot, wall, BEYOND);
    let at_zero = rig.render(&shot)?;

    // Time moves the pattern.
    let mut later = shot.clone();
    later.time = 1.0;
    let moved = rig.render(&later)?;
    assert!(max_difference(&at_zero, &moved) > 0.01, "the pattern moved");

    // Exact symmetry: advecting by wind * dt equals moving the camera by
    // -wind * dt.
    let mut stand_in = shot.clone();
    stand_in.settings = Some(lumps());
    stand_in.time = 0.0;
    stand_in.origin = [-40.0, 0.0, 0.0];
    let equivalent = rig.render(&stand_in)?;
    assert!(
        max_difference(&moved, &equivalent) < 5e-4,
        "wind over time equals a camera shifted against it: {}",
        max_difference(&moved, &equivalent)
    );
    // The reverse wind is a different image: direction matters.
    let mut reversed = later.clone();
    reversed.settings = Some(CloudSettings {
        wind: [-40.0, 0.0, 0.0],
        ..lumps()
    });
    let backwards = rig.render(&reversed)?;
    assert!(max_difference(&moved, &backwards) > 0.01);

    // Direction on screen: a wind toward +x slides the pattern toward the
    // right edge, a wind toward -x toward the left.
    let row =
        |image: &HdrImage| -> Vec<f64> { (0..65).map(|x| rgb(image.pixel(x, 18))[0]).collect() };
    let best = |image: &HdrImage| {
        let (base, now) = (row(&at_zero), row(image));
        (-10..=10)
            .min_by(|a, b| {
                shifted_error(&now, &base, *a)
                    .partial_cmp(&shifted_error(&now, &base, *b))
                    .unwrap()
            })
            .unwrap()
    };
    let right = best(&moved);
    let left = best(&backwards);
    eprintln!("pattern shift: wind +x {right} px, wind -x {left} px");
    assert!(right >= 1, "+x wind moves the pattern right: {right}");
    assert!(left <= -1, "-x wind moves the pattern left: {left}");

    // No wind: the clock changes nothing, to the bit.
    let mut calm = shot.clone();
    calm.settings = Some(lumps());
    let a = rig.render(&calm)?;
    calm.time = 1.0e6;
    let b = rig.render(&calm)?;
    assert_eq!(a.pixels, b.pixels, "zero wind is static");
    // And the clock is the only input: the same time is the same image.
    assert_eq!(rig.render(&later)?.pixels, moved.pixels);
    Ok(())
}

// -- lifetime --------------------------------------------------------------

#[test]
#[ignore = "requires a GPU adapter"]
fn disabled_or_unconfigured_clouds_are_identical_to_a_pipeline_without_them() -> Result<()> {
    let mut baseline_rig = Rig::new(false, false)?;
    let mut rig = Rig::new(true, false)?;
    let mut shot = Shot::new(11);
    shot.sun = true;
    shot.ambient = 0.2;
    shot.settings = Some(lumpy());
    for rig in [&baseline_rig, &rig] {
        rig.wall_at(&shot, [0.4, 0.5, 0.6], BEYOND);
    }
    let baseline = baseline_rig.render(&Shot {
        clouds: false,
        ..shot.clone()
    })?;
    let clouded = rig.render(&shot)?;
    assert!(max_difference(&clouded, &baseline) > 0.05);
    // Settings present but the feature disabled in the view.
    let mut off = shot.clone();
    off.clouds = false;
    assert_eq!(
        rig.render(&off)?.pixels,
        baseline.pixels,
        "disabled feature"
    );
    // Feature enabled but the view has no settings.
    let mut none = shot.clone();
    none.settings = None;
    assert_eq!(rig.render(&none)?.pixels, baseline.pixels, "no settings");
    // Zero density or coverage change nothing either.
    for thin in [
        CloudSettings {
            density: 0.0,
            ..lumpy()
        },
        CloudSettings {
            coverage: 0.0,
            ..lumpy()
        },
    ] {
        let mut s = shot.clone();
        s.settings = Some(thin);
        assert_eq!(rig.render(&s)?.pixels, baseline.pixels, "invisible clouds");
    }
    // Re-enabling restores the clouded image exactly.
    assert_eq!(rig.render(&shot)?.pixels, clouded.pixels);
    // An empty, uncovered sky really renders black.
    baseline_rig.set_wall(None);
    assert!(
        baseline_rig
            .render(&Shot {
                clouds: false,
                ..shot.clone()
            })?
            .pixels
            .iter()
            .all(|p| p[..3] == [0.0; 3])
    );
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn resize_two_views_and_forget_view() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let wall = [0.5f32; 3];
    let mut a = Shot::new(20);
    a.settings = Some(CloudSettings {
        density: 0.01,
        ..slab()
    });
    let mut b = Shot::new(21);
    b.size = [41, 29];
    b.settings = Some(CloudSettings {
        density: 0.002,
        ..slab()
    });
    rig.wall_at(&a, wall, BEYOND);
    let (ia, ib) = (rig.render(&a)?, rig.render(&b)?);
    assert_eq!((ia.size, ib.size), ([65, 37], [41, 29]));
    assert_close(
        rgb(ia.pixel(20, 12)),
        a.expected(20, 12, wall.map(f64::from), Some(BEYOND)),
        0.02,
        "view A",
    );
    // Interleaved frames keep their settings apart.
    assert_eq!(rig.render(&a)?.pixels, ia.pixels);
    assert_eq!(rig.clouds.view_count(), 2);

    // Resize view A: the targets recreate and the clouds follow.
    a.size = [97, 53];
    rig.wall_at(&a, wall, BEYOND);
    let resized = rig.render(&a)?;
    assert_eq!(resized.size, [97, 53]);
    for (x, y) in [(48, 20), (5, 45), (90, 3)] {
        assert_close(
            rgb(resized.pixel(x, y)),
            a.expected(x, y, wall.map(f64::from), Some(BEYOND)),
            0.02,
            &format!("resized A ({x},{y})"),
        );
    }

    // Forgetting a view drops its cloud state with its targets.
    rig.scene.forget_view(a.id);
    assert_eq!(rig.clouds.view_count(), 1);
    assert!(rig.clouds.get(a.id)?.is_none());
    // Rendering the forgotten id again without settings draws no clouds.
    let mut gone = a.clone();
    gone.settings = None;
    let plain = rig.render(&gone)?;
    assert_close(
        rgb(plain.pixel(48, 20)),
        wall.map(f64::from),
        0.0005,
        "forgotten view has no clouds",
    );
    Ok(())
}

/// Projection jitter (render pixels) and the relative tolerance of its checks.
const JITTER: [f32; 2] = [0.95, -0.9];
const JITTER_TOLERANCE: f64 = 0.02;

/// A jittered projection moves the rasterized image and the reconstructed rays
/// together: the clouds still match the reference for the shifted ray of each
/// pixel.
#[test]
#[ignore = "requires a GPU adapter"]
fn jittered_views_march_the_shifted_ray() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let wall = [0.5f32; 3];
    let mut shot = Shot::new(40);
    shot.pitch = 0.9;
    shot.settings = Some(CloudSettings {
        density: 0.02,
        ..slab()
    });
    shot.jitter = JITTER;
    rig.wall_at(&shot, wall, BEYOND);
    let image = rig.render(&shot)?;
    let unjittered = Shot {
        jitter: [0.0; 2],
        ..shot.clone()
    };
    assert_ne!(rig.render(&unjittered)?.pixels, image.pixels);
    let [w, h] = shot.size;
    let mut sensitive = 0;
    for y in 0..h {
        for x in 0..w {
            let want = shot.expected(x, y, wall.map(f64::from), Some(BEYOND));
            assert_close(
                rgb(image.pixel(x, y)),
                want,
                JITTER_TOLERANCE,
                &format!("jittered cloud pixel ({x},{y})"),
            );
            // Pixels where ignoring the jitter would leave the tolerance.
            if misses(
                unjittered.expected(x, y, wall.map(f64::from), Some(BEYOND)),
                want,
                JITTER_TOLERANCE,
            ) {
                sensitive += 1;
            }
        }
    }
    assert!(sensitive >= 20, "only {sensitive} jitter-sensitive pixels");
    Ok(())
}
