use super::*;
use glam::{DVec3, Mat4, Quat, Vec3};

fn volume(shape: FogVolumeShape, softness: f32) -> FogVolume {
    FogVolume {
        shape,
        world_from_unit: Mat4::from_scale_rotation_translation(
            Vec3::new(4.0, 2.0, 3.0),
            Quat::from_rotation_y(0.4),
            Vec3::new(1.0, 1.5, -20.0),
        ),
        density: 0.3,
        albedo: [0.9, 0.2, 0.1],
        softness,
    }
}

/// A ray from the origin toward `toward`.
fn ray(toward: [f64; 3]) -> FogRay {
    FogRay {
        origin: [0.0; 3],
        dir: DVec3::from(toward).normalize().to_array(),
        air: 60.0,
        reach: 60.0,
    }
}

fn frame(density: f32) -> FogFrame {
    let settings = FogSettings {
        density,
        height_falloff: 0.0,
        albedo: [0.1, 0.2, 0.9],
        ..Default::default()
    };
    FogFrame::new(settings, [0.0; 3], 0.0).unwrap()
}

/// Midpoint integral of the documented density, the check of the quadrature.
fn numeric_depth(volume: &FogVolume, ray: &FogRay) -> f64 {
    let unit_from_world = volume.world_from_unit.as_dmat4().inverse();
    let n = 200_000;
    let ds = ray.reach / f64::from(n);
    let softness = f64::from(volume.softness);
    (0..n)
        .map(|i| {
            let s = (f64::from(i) + 0.5) * ds;
            let p = unit_from_world
                .transform_point3(DVec3::from(ray.origin) + DVec3::from(ray.dir) * s);
            let (inside, profile) = match volume.shape {
                FogVolumeShape::Box => (
                    p.abs().max_element() <= 1.0,
                    (DVec3::ONE - p * p).element_product(),
                ),
                FogVolumeShape::Ellipsoid => (p.length_squared() <= 1.0, 1.0 - p.length_squared()),
            };
            if inside {
                f64::from(volume.density) * (1.0 - softness + softness * profile) * ds
            } else {
                0.0
            }
        })
        .sum()
}

#[test]
fn volumes_enforce_every_range_and_an_invertible_affine_transform() {
    let bad = |change: fn(&mut FogVolume)| {
        let mut volume = volume(FogVolumeShape::Box, 0.5);
        change(&mut volume);
        volume.validate().is_err()
    };
    assert!(!bad(|_| {}));
    assert!(bad(|v| v.density = -0.1));
    assert!(bad(|v| v.density = 10.1));
    assert!(bad(|v| v.density = f32::NAN));
    assert!(bad(|v| v.albedo[1] = 1.1));
    assert!(bad(|v| v.albedo[0] = f32::NAN));
    assert!(bad(|v| v.softness = 1.1));
    assert!(bad(|v| v.softness = f32::INFINITY));
    assert!(bad(|v| v.world_from_unit = Mat4::ZERO));
    assert!(bad(|v| v.world_from_unit = Mat4::NAN));
    assert!(bad(
        |v| v.world_from_unit = Mat4::from_scale(Vec3::new(1.0, 0.0, 1.0))
    ));
    assert!(bad(|v| v.world_from_unit.x_axis.w = 0.5));
}

#[test]
fn volume_depth_is_the_exact_integral_of_its_profile() {
    for shape in [FogVolumeShape::Box, FogVolumeShape::Ellipsoid] {
        for softness in [0.0, 0.5, 1.0] {
            let volume = volume(shape, softness);
            for toward in [[0.05, 0.05, -1.0], [0.0, 0.08, -1.0], [0.12, 0.02, -1.0]] {
                let ray = ray(toward);
                let exact = volume.optical_depth(&ray, 0.0, ray.reach);
                let numeric = numeric_depth(&volume, &ray);
                assert!(numeric > 0.1, "{shape:?}: the ray hits");
                assert!(
                    (exact - numeric).abs() < 1e-3 * numeric,
                    "{shape:?} softness {softness} {toward:?}: {exact} vs {numeric}"
                );
                // Splitting the ray splits the depth.
                let parts = volume.optical_depth(&ray, 0.0, 20.0)
                    + volume.optical_depth(&ray, 20.0, ray.reach);
                assert!((parts - exact).abs() < 1e-9);
            }
            // Beside, behind and short of the volume there is nothing.
            assert_eq!(volume.span(&ray([1.0, 0.0, -1.0])), None);
            assert_eq!(volume.span(&ray([0.0, 0.0, 1.0])), None);
            let short = FogRay {
                reach: 10.0,
                ..ray([0.05, 0.05, -1.0])
            };
            assert_eq!(volume.optical_depth(&short, 0.0, 10.0), 0.0);
        }
    }
    // From inside, the ray starts at once.
    let inside = FogRay {
        origin: [1.0, 1.5, -20.0],
        ..ray([0.0, 1.0, 0.0])
    };
    let span = volume(FogVolumeShape::Box, 0.0).span(&inside).unwrap();
    assert!(span.0 == 0.0 && (span.1 - 2.0).abs() < 1e-6, "{span:?}");
}

#[test]
fn the_mean_albedo_favours_the_medium_in_front() {
    let clear = frame(0.0);
    let toward = ray([0.05, 0.08, -1.0]);
    let red = FogVolume {
        density: 2.0,
        ..volume(FogVolumeShape::Box, 0.0)
    };
    // No fog at all keeps the air's albedo; a volume alone gives its own.
    let none = mean_albedo(&clear, &[], &toward);
    assert!((none[2] - 0.9).abs() < 1e-6);
    let alone = mean_albedo(&clear, &[red], &toward);
    assert!((alone[0] - 0.9).abs() < 1e-6 && (alone[2] - 0.1).abs() < 1e-6);
    // An opaque volume hides one of another colour behind it, not one in front.
    let blue = FogVolume {
        world_from_unit: Mat4::from_translation(Vec3::new(0.0, 0.0, -20.0)) * red.world_from_unit,
        albedo: [0.0, 0.0, 1.0],
        ..red
    };
    let front_red = mean_albedo(&clear, &[blue, red], &toward);
    assert!(front_red[0] > 0.85 && front_red[2] < 0.15, "{front_red:?}");
    // Overlapping volumes of one density mix evenly.
    let overlapping = FogVolume {
        world_from_unit: red.world_from_unit,
        ..blue
    };
    let mixed = mean_albedo(&clear, &[red, overlapping], &toward);
    assert!((mixed[0] - 0.45).abs() < 1e-6 && (mixed[2] - 0.55).abs() < 1e-6);
}

#[test]
fn volumes_add_to_the_air_and_without_them_the_reference_is_the_old_one() {
    let air = frame(0.01);
    let toward = ray([0.05, 0.08, -1.0]);
    let sun = Some(([0.0, 1.0, 0.0], [2.0; 3]));
    let (scene, ambient) = ([0.5; 3], [0.2; 3]);
    let plain = fogged(&air, toward.dir, toward.reach, scene, sun, ambient);
    let same = fogged_with_volumes(&air, &[], &toward, scene, sun, ambient);
    for k in 0..3 {
        assert!((plain[k] - same[k]).abs() < 1e-9);
    }
    let volume = volume(FogVolumeShape::Ellipsoid, 0.0);
    let black = [0.0; 3];
    let through = fogged_with_volumes(&frame(0.0), &[volume], &toward, scene, None, black);
    let t = (-volume.optical_depth(&toward, 0.0, toward.reach)).exp();
    assert!(t < 0.7 && (through[0] - 0.5 * t).abs() < 1e-9);
}

#[test]
fn controls_hold_volumes_count_them_and_tell_a_submerged_camera_apart() {
    let controls = FogControls::default();
    let view = ViewId(3);
    let one = volume(FogVolumeShape::Box, 0.5);
    controls
        .set_with_volumes(view, frame(0.0), vec![one; MAX_FOG_VOLUMES])
        .unwrap();
    assert_eq!(controls.volumes(view).unwrap().len(), MAX_FOG_VOLUMES);
    // Too many, or an invalid one, leaves the previous state.
    let many = vec![one; MAX_FOG_VOLUMES + 1];
    let error = controls
        .set_with_volumes(view, frame(0.0), many)
        .unwrap_err();
    assert!(matches!(error, crate::Error::Invalid(_)), "{error}");
    let broken = FogVolume {
        density: f32::NAN,
        ..one
    };
    assert!(
        controls
            .set_with_volumes(view, frame(0.0), vec![broken])
            .is_err()
    );
    assert_eq!(controls.volumes(view).unwrap().len(), MAX_FOG_VOLUMES);

    controls
        .set_submerged(view, frame(0.02), vec![one])
        .unwrap();
    assert!(controls.get(view).unwrap().is_none());
    assert_eq!(controls.submerged(view).unwrap(), Some(frame(0.02)));
    controls.set(view, Some(frame(0.02))).unwrap();
    assert!(controls.submerged(view).unwrap().is_none());
    assert!(controls.volumes(view).unwrap().is_empty());
}

#[test]
fn the_view_uniform_carries_the_volumes_after_the_medium() {
    assert_eq!(std::mem::size_of::<FogVolumeUniform>(), 80);
    // The medium, the volumes and the clouds that blended surfaces see.
    let clouds = std::mem::size_of::<crate::clouds::CloudSurfaceUniform>() as u64;
    assert_eq!(
        FOG_VIEW_UNIFORM_BYTES,
        96 + 80 * MAX_FOG_VOLUMES as u64 + clouds
    );
    let one = volume(FogVolumeShape::Ellipsoid, 0.25);
    let fog = ViewFog {
        frame: frame(0.02),
        volumes: vec![one].into(),
        placement: FogPlacement::BeyondWater,
        budget: None,
    };
    let uniform = FogViewUniform::new(&fog);
    assert_eq!(uniform.medium.seed[2..], [1, 1]);
    assert_eq!(uniform.volumes[0], FogVolumeUniform::new(&one));
    assert_eq!(uniform.volumes[1], FogVolumeUniform::zeroed());
    let words: &[f32] = bytemuck::cast_slice(bytemuck::bytes_of(&uniform.volumes[0]));
    // The rows map the centre to zero, then albedo, extinction, shape and softness.
    let centre = [1.0, 1.5, -20.0, 1.0];
    for row in 0..3 {
        let value: f32 = (0..4).map(|k| words[4 * row + k] * centre[k]).sum();
        assert!(value.abs() < 1e-5, "row {row}: {value}");
    }
    assert_eq!(words[12..18], [0.9, 0.2, 0.1, 0.3, 1.0, 0.25]);
}

#[test]
fn the_surface_module_composes_for_blended_surfaces() {
    let source = "#import engine::fog
@fragment fn fs_main(@builtin(position) at: vec4<f32>) -> @location(0) vec4<f32> {
    return vec4<f32>(engine_surface_fog(vec3<f32>(1.0), at.xyz, at.xy), 1.0);
}";
    let composed = crate::ShaderComposer::new().compose(source).unwrap();
    crate::validate_wgsl(&composed).unwrap();
}
