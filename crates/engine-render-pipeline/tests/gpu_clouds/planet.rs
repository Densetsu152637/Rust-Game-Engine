//! The curved layer and the sunlight through an atmosphere.

use super::rig::*;

#[test]
#[ignore = "requires a GPU adapter"]
fn a_curved_layer_reaches_down_to_the_horizon() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    rig.set_wall(None);
    // Level view of a thin layer: the centre row looks along the horizon.
    let mut shot = Shot::new(60);
    shot.pitch = 0.0;
    shot.ambient = 0.5;
    shot.settings = Some(CloudSettings {
        density: 0.0005,
        planet_radius: 1.0e5,
        ..slab()
    });
    let mut flat = shot.clone();
    flat.settings = Some(CloudSettings {
        density: 0.0005,
        ..slab()
    });
    let (round, level) = (rig.render(&shot)?, rig.render(&flat)?);
    let centre = |image: &HdrImage| rgb(image.pixel(32, 18))[0];
    assert_eq!(centre(&level), 0.0, "a flat layer never meets a level ray");
    assert!(centre(&round) > 0.05, "a curved one does");
    for y in 0..37 {
        for x in [0, 20, 32, 64] {
            assert_close(
                rgb(round.pixel(x, y)),
                shot.expected(x, y, [0.0; 3], None),
                0.04,
                &format!("curved pixel ({x},{y})"),
            );
        }
        if y > 18 {
            assert_eq!(rgb(round.pixel(32, y)), [0.0; 3], "behind the planet");
        }
    }
    // The Earth's horizon hides the default layer until 138 km away.
    let mut earth = shot.clone();
    earth.settings = Some(CloudSettings {
        planet_radius: 6.36e6,
        max_distance: 1.0e6,
        noise_amount: 0.0,
        density: 5.0e-6,
        ..Default::default()
    });
    let image = rig.render(&earth)?;
    for (x, y) in [(32, 18), (3, 18), (32, 17), (32, 10), (60, 2)] {
        let want = earth.expected(x, y, [0.0; 3], None);
        assert!(want[0] > 0.0, "the layer covers ({x},{y})");
        assert_close(
            rgb(image.pixel(x, y)),
            want,
            0.04,
            &format!("Earth pixel ({x},{y})"),
        );
    }
    // From above, rays that miss the planet see the layer beyond its horizon.
    let mut above = shot.clone();
    above.camera[1] = 2000.0;
    above.pitch = -0.2;
    let image = rig.render(&above)?;
    for (x, y) in SAMPLES {
        assert_close(
            rgb(image.pixel(x, y)),
            above.expected(x, y, [0.0; 3], None),
            0.04,
            &format!("above pixel ({x},{y})"),
        );
    }
    Ok(())
}

/// A sunlit view up at clouds that follow the atmosphere.
fn sunlit_shot(id: u64) -> Shot {
    let mut shot = Shot::new(id);
    shot.linked = true;
    shot.atmosphere = true;
    shot.sun = true;
    shot
}

/// The light that a layer from `base` to 200 m above it adds at the centre of `shot`
/// with the sun at `elevation` degrees. Checks the image against the reference.
fn added_light(rig: &mut Rig, shot: &mut Shot, base: f32, elevation: f32) -> Result<[f64; 3]> {
    shot.settings = Some(CloudSettings {
        base_altitude: base,
        top_altitude: base + 200.0,
        density: 0.01,
        ..slab()
    });
    shot.sun_elevation = elevation;
    let backdrop = rig.render(&Shot {
        clouds: false,
        ..shot.clone()
    })?;
    let image = rig.render(shot)?;
    for (x, y) in [(32, 18), (10, 10), (55, 4)] {
        assert_close(
            rgb(image.pixel(x, y)),
            shot.expected(x, y, rgb(backdrop.pixel(x, y)), None),
            0.06,
            &format!("layer at {base} m, sun at {elevation} degrees, pixel ({x},{y})"),
        );
    }
    let (x, y) = (32, 18);
    let mut dark = shot.clone();
    dark.sun = false;
    let covered = dark.expected(x, y, rgb(backdrop.pixel(x, y)), None);
    let seen = rgb(image.pixel(x, y));
    Ok(std::array::from_fn(|k| seen[k] - covered[k]))
}

#[test]
#[ignore = "requires a GPU adapter"]
fn the_air_and_the_planet_attenuate_the_sun_at_the_altitude_of_the_clouds() -> Result<()> {
    let mut rig = Rig::linked()?;
    rig.set_wall(None);
    let mut shot = sunlit_shot(61);
    let mut added = |base: f32, elevation: f32| added_light(&mut rig, &mut shot, base, elevation);
    let noon = added(100.0, 60.0)?;
    let low = added(100.0, 4.0)?;
    assert!(low[0] > 0.0);
    assert!(
        low[2] / low[0] < 0.5 * noon[2] / noon[0],
        "a low sun reddens the clouds: {low:?} vs {noon:?}"
    );
    // The same low sun is less red at 8 km, above most of the air.
    let high = added(8000.0, 4.0)?;
    assert!(
        high[2] / high[0] > 1.2 * low[2] / low[0],
        "{high:?} vs {low:?}"
    );
    // Two degrees below the horizon the planet hides the sun from the low layer
    // (its horizon dips 0.3 degrees) but not from the high one (2.9 degrees).
    let (low, high) = (added(100.0, -2.0)?, added(8000.0, -2.0)?);
    assert!(high[0] > 5.0e-4, "the high layer glows: {high:?}");
    assert!(low[0].abs() < 1.0e-3, "the low one is dark: {low:?}");
    Ok(())
}

/// Clouds far above a thin atmosphere: a sun below the horizontal shines on them past
/// the air until its rays cross it.
#[test]
#[ignore = "requires a GPU adapter"]
fn above_a_thin_atmosphere_only_rays_that_cross_it_lose_light() -> Result<()> {
    let mut rig = Rig::linked()?;
    rig.set_wall(None);
    let mut shot = sunlit_shot(62);
    shot.air.atmosphere_radius = shot.air.planet_radius + 1000.0;
    // At 8 km these rays pass 7 km above the ground, outside the air.
    let past = added_light(&mut rig, &mut shot, 8000.0, -1.0)?;
    assert!(past[0] > 0.01, "the layer is lit: {past:?}");
    assert!(past[2] / past[0] > 0.9, "and white: {past:?}");
    // These pass a few hundred metres above the ground.
    let through = added_light(&mut rig, &mut shot, 8000.0, -2.9)?;
    assert!(through[0] > 0.001, "{through:?}");
    assert!(through[2] / through[0] < 0.4, "reddened: {through:?}");
    Ok(())
}
