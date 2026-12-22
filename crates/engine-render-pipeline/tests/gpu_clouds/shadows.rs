//! The shadows of the clouds on the ground and in the fog.

use super::rig::*;

/// Steps of the CPU depth toward the sun, finer than the map's.
const SHADOW_REFERENCE_STEPS: u32 = 400;

/// A lit, level floor 20 km wide at world height `y` relative to the origin.
pub(super) fn floor(gpu: &GpuContext, y: f32) -> Result<SceneMesh<'static>> {
    let vertex = |x, z| EngineVertex {
        position: [x, y, z],
        uv: [0.0; 2],
        color: [1.0; 4],
        normal: [0.0, 1.0, 0.0],
    };
    let mesh = GpuMesh::from_engine_vertices(
        &gpu.device,
        "clouds test floor",
        &[
            vertex(-1.0e4, 1.0e4),
            vertex(1.0e4, 1.0e4),
            vertex(1.0e4, -1.0e4),
            vertex(-1.0e4, -1.0e4),
        ],
        &[0, 1, 2, 0, 2, 3],
    )?;
    Ok(SceneMesh {
        id: "floor",
        mesh,
        world_from_local: Mat4::IDENTITY,
        shader: None,
        params: MaterialParams::default(),
        base_color: None,
        metallic_roughness: None,
        normal_map: None,
        lightmap: None,
    })
}

/// Looking down at the ground from 50 m, below broken clouds that cast shadows.
/// The cloud pass itself is off, so only the shadows change pixels.
pub(super) fn ground_shot(id: u64) -> Shot {
    let mut shot = Shot::new(id);
    shot.camera[1] = 50.0;
    shot.pitch = -0.9;
    shot.sun = true;
    shot.sun_elevation = 50.0;
    shot.sun_azimuth = 120.0;
    shot.clouds = false;
    shot.settings = Some(CloudSettings {
        shadow_strength: 1.0,
        shadow_distance: 400.0,
        ..lumpy()
    });
    shot
}

/// `shot` without cloud shadows.
pub(super) fn unshadowed(shot: &Shot) -> Shot {
    Shot {
        settings: shot.settings.map(|settings| CloudSettings {
            shadow_strength: 0.0,
            ..settings
        }),
        ..shot.clone()
    }
}

/// Offset from the camera of the point of pixel (x, y) at height `y0` of the scene.
fn floor_offset(shot: &Shot, x: u32, y: u32, y0: f32) -> [f64; 3] {
    let dir = shot.dir(x, y);
    let t = f64::from(y0 - shot.camera[1]) / dir[1];
    assert!(t > 0.0, "the pixel sees the floor");
    dir.map(|d| d * t)
}

/// Largest error of the sun's visibility below the layer, where the map holds the
/// whole optical depth.
const BELOW: f64 = 0.04;

/// Assert that the shadows of `shot` on a floor at `y0` scale each sample by the
/// reference's visibility within `tolerance`, and return the visibilities.
pub(super) fn check_shadows(
    rig: &mut Rig,
    shot: &Shot,
    y0: f32,
    tolerance: f64,
    what: &str,
) -> Result<Vec<f64>> {
    let lit = rig.render(&unshadowed(shot))?;
    let shadowed = rig.render(shot)?;
    let mut visibilities = Vec::new();
    for (x, y) in SAMPLES {
        let offset = floor_offset(shot, x, y, y0);
        let want = sun_visibility(
            &shot.drawn(),
            offset,
            shot.sun_dir(),
            SHADOW_REFERENCE_STEPS,
        );
        let sun = rgb(lit.pixel(x, y))[1];
        assert!(sun > 0.05, "{what}: the floor is lit");
        let got = rgb(shadowed.pixel(x, y))[1] / sun;
        assert!(
            (got - want).abs() < tolerance,
            "{what} pixel ({x},{y}): visibility {got} vs reference {want}"
        );
        visibilities.push(want);
    }
    Ok(visibilities)
}

#[test]
#[ignore = "requires a GPU adapter"]
fn clouds_shadow_the_ground_like_the_reference() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    rig.meshes = vec![floor(&rig.gpu, 0.0)?];
    let shot = ground_shot(50);
    let visibilities = check_shadows(&mut rig, &shot, 0.0, BELOW, "broken clouds")?;
    let range = visibilities
        .iter()
        .fold((1.0f64, 0.0f64), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
    eprintln!("ground visibility {visibilities:.3?}");
    assert!(range.1 - range.0 > 0.15, "light and shadow: {range:?}");

    // Wind, a far origin and a low sun move the shadows with the clouds.
    let mut windy = shot.clone();
    windy.settings = windy.settings.map(|settings| CloudSettings {
        wind: [30.0, 0.0, -20.0],
        ..settings
    });
    windy.time = 3.0;
    windy.origin = [2.0e6, 0.0, -5.0e6];
    windy.sun_elevation = 25.0;
    check_shadows(&mut rig, &windy, 0.0, BELOW, "wind")?;

    // A uniform layer dims the ground by its slant transmittance.
    let mut uniform = shot.clone();
    uniform.settings = Some(CloudSettings {
        shadow_strength: 0.5,
        ..slab()
    });
    let slab = slab_transmittance(0.005, 200.0, uniform.sun_dir()[1]);
    for visibility in check_shadows(&mut rig, &uniform, 0.0, BELOW, "uniform")? {
        assert!((visibility - (0.5 + 0.5 * slab)).abs() < 1e-3);
    }

    // Around a small planet the same layer curves away from the flat ground.
    let mut round = shot.clone();
    round.settings = round.settings.map(|settings| CloudSettings {
        planet_radius: 2.0e3,
        ..settings
    });
    check_shadows(&mut rig, &round, 0.0, BELOW, "curved layer")?;
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn points_inside_the_layer_see_only_the_clouds_above_them() -> Result<()> {
    let mut rig = Rig::new(true, false)?;
    let mut shot = ground_shot(51);
    shot.settings = Some(CloudSettings {
        shadow_strength: 1.0,
        shadow_distance: 400.0,
        ..slab()
    });
    let mut previous = 0.0;
    for height in [0.0, 150.0, 220.0, 320.0] {
        rig.meshes = vec![floor(&rig.gpu, height)?];
        shot.camera[1] = height + 50.0;
        // Inside, the map spreads the optical depth evenly between the first and the
        // last cloud, which the height profile of the layer does not.
        let tolerance = if height < 100.0 { BELOW } else { 0.12 };
        let what = format!("floor at {height} m");
        let seen = check_shadows(&mut rig, &shot, height, tolerance, &what)?;
        assert!(seen[0] > previous, "less cloud above: {seen:?}");
        previous = seen[0];
    }
    assert_eq!(previous, 1.0, "nothing above the layer");
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn cloud_shadows_leave_everything_else_alone() -> Result<()> {
    let mut plain_rig = Rig::new(false, false)?;
    plain_rig.meshes = vec![floor(&plain_rig.gpu, 0.0)?];
    let mut rig = Rig::new(true, false)?;
    rig.meshes = vec![floor(&rig.gpu, 0.0)?];
    let mut shot = ground_shot(52);
    shot.ambient = 0.2;
    let baseline = plain_rig.render(&shot)?;
    let shadowed = rig.render(&shot)?;
    assert!(max_difference(&shadowed, &baseline) > 0.01);
    // No strength, no clouds and no settings are the image without the feature.
    let without = |change: fn(&mut CloudSettings)| {
        let mut shot = shot.clone();
        if let Some(settings) = &mut shot.settings {
            change(settings);
        }
        shot
    };
    let mut unset = shot.clone();
    unset.settings = None;
    for (what, shot) in [
        ("strength", without(|s| s.shadow_strength = 0.0)),
        ("coverage", without(|s| s.coverage = 0.0)),
        ("settings", unset),
    ] {
        assert_eq!(rig.render(&shot)?.pixels, baseline.pixels, "no {what}");
    }
    assert_eq!(rig.render(&shot)?.pixels, shadowed.pixels, "back on");
    // Only the sun is shadowed: in the shade of an opaque layer the ambient light
    // stays.
    let opaque = without(|s| {
        s.density = 1.0;
        s.coverage = 1.0;
        s.noise_amount = 0.0;
    });
    let dark = Shot {
        sun: false,
        ..unshadowed(&shot)
    };
    let (shade, ambient) = (rig.render(&opaque)?, rig.render(&dark)?);
    assert!(max_difference(&shade, &ambient) < 1e-3);
    // The ground beyond the map is lit.
    let near = without(|s| s.shadow_distance = 100.0);
    let image = rig.render(&near)?;
    let (x, y) = (32, 0);
    let offset = floor_offset(&near, x, y, 0.0);
    assert!(offset[2].abs() > 95.0, "far ahead: {offset:?}");
    let edge = Shot {
        sun_azimuth: 90.0,
        ..near.clone()
    };
    // With the sun to the side the view direction lies in the plane of the map.
    assert_close(
        rgb(rig.render(&edge)?.pixel(x, y)),
        rgb(rig.render(&unshadowed(&edge))?.pixel(x, y)),
        0.002,
        "outside the map",
    );
    assert!(max_difference(&image, &baseline) > 0.01, "inside it");
    Ok(())
}

#[test]
#[ignore = "requires a GPU adapter"]
fn light_shafts_between_the_clouds_reach_the_froxel_fog() -> Result<()> {
    const SIGMA: f64 = 0.02;
    const WALL: f32 = 80.0;
    let mut rig = Rig::new(true, true)?;
    let mut shot = ground_shot(53);
    shot.pitch = 0.0;
    shot.fog = Some(FogSettings {
        density: SIGMA as f32,
        height_falloff: 0.0,
        albedo: [0.9; 3],
        anisotropy: 0.0,
        froxels: Some(FroxelSettings::default()),
        ..Default::default()
    });
    rig.wall_at(&shot, [0.0; 3], WALL);
    let clear = rig.render(&unshadowed(&shot))?;
    let shafts = rig.render(&shot)?;
    let mut range = (1.0f64, 0.0f64);
    for (x, y) in SAMPLES {
        // The opacity-weighted visibility of the sun along the ray, on a black wall.
        let (dir, distance) = (shot.dir(x, y), shot.wall_distance(x, y, WALL));
        let steps = 200;
        let ds = distance / f64::from(steps);
        let (mut sum, mut weights) = (0.0, 0.0);
        for i in 0..steps {
            let s = (f64::from(i) + 0.5) * ds;
            let weight = (-SIGMA * s).exp();
            let offset = dir.map(|d| d * s);
            sum += weight * sun_visibility(&shot.drawn(), offset, shot.sun_dir(), 100);
            weights += weight;
        }
        let want = sum / weights;
        let sun = rgb(clear.pixel(x, y))[1];
        assert!(sun > 0.01, "the fog is lit");
        let got = rgb(shafts.pixel(x, y))[1] / sun;
        assert!(
            (got - want).abs() < 0.05,
            "shaft pixel ({x},{y}): {got} vs reference {want}"
        );
        range = (range.0.min(want), range.1.max(want));
    }
    eprintln!("fog visibility {range:.3?}");
    assert!(range.0 < 0.95, "the clouds darken the fog: {range:?}");
    assert!(
        range.1 - range.0 > 0.02,
        "shafts differ across the image: {range:?}"
    );
    Ok(())
}

/// A box of fog in the shade of the clouds, under clouds that are drawn too: the light
/// of the volume has the visibility of the reference, and the clouds, the shadows and the
/// fog share the view without losing each other's inputs.
#[test]
#[ignore = "requires a GPU adapter"]
fn a_fog_volume_takes_the_shadows_of_the_clouds() -> Result<()> {
    const SIGMA: f64 = 0.03;
    const WALL: f32 = 80.0;
    let mut rig = Rig::new(true, true)?;
    let mut shot = ground_shot(54);
    shot.pitch = 0.0;
    shot.clouds = true;
    // No fog but the volume: 10 to 70 m ahead, wider than the view.
    shot.fog = Some(FogSettings {
        density: 0.0,
        anisotropy: 0.0,
        froxels: Some(FroxelSettings::default()),
        ..Default::default()
    });
    shot.volumes = vec![FogVolume {
        shape: FogVolumeShape::Box,
        world_from_unit: Mat4::from_scale_rotation_translation(
            Vec3::new(120.0, 60.0, 30.0),
            Quat::IDENTITY,
            Vec3::new(0.0, 50.0, -40.0),
        ),
        density: SIGMA as f32,
        albedo: [0.9; 3],
        softness: 0.0,
    }];
    rig.wall_at(&shot, [0.0; 3], WALL);
    let clear = rig.render(&unshadowed(&shot))?;
    let shaded = rig.render(&shot)?;
    let mut lowest = 1.0f64;
    for (x, y) in SAMPLES {
        let dir = shot.dir(x, y);
        let ray = FogRay {
            origin: shot.camera.map(f64::from),
            dir,
            air: 0.0,
            reach: shot.wall_distance(x, y, WALL),
        };
        // The volume without shadows, on a black wall in front of every cloud.
        let lit = fogged_with_volumes(
            &shot.fog_frame(),
            &shot.volumes,
            &ray,
            [0.0; 3],
            shot.sun_light(),
            [0.0; 3],
        );
        assert_close(rgb(clear.pixel(x, y)), lit, 0.03, "the volume in the sun");
        let (enter, leave) = shot.volumes[0]
            .span(&ray)
            .expect("the ray meets the volume");
        let steps = 200;
        let ds = (leave - enter) / f64::from(steps);
        let (mut sum, mut weights) = (0.0, 0.0);
        for i in 0..steps {
            let s = (f64::from(i) + 0.5) * ds;
            let weight = (-SIGMA * s).exp();
            let offset = dir.map(|d| d * (enter + s));
            sum += weight * sun_visibility(&shot.drawn(), offset, shot.sun_dir(), 100);
            weights += weight;
        }
        let want = sum / weights;
        let got = rgb(shaded.pixel(x, y))[1] / rgb(clear.pixel(x, y))[1];
        assert!(
            (got - want).abs() < 0.06,
            "volume pixel ({x},{y}): {got} vs reference {want}"
        );
        lowest = lowest.min(want);
    }
    assert!(lowest < 0.95, "the clouds darken the volume: {lowest}");
    Ok(())
}
