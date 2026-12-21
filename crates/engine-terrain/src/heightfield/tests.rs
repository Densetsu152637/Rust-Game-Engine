use super::*;

fn ramp() -> Heightfield {
    // h = x + 2 z on a 5x4 grid with spacing 2: planar, so every sampler is exact.
    let heights = (0..4)
        .flat_map(|r| (0..5).map(move |c| (c as f32 * 2.0) + 2.0 * (r as f32 * 2.0)))
        .collect();
    Heightfield::from_heights(5, 4, 2.0, heights).unwrap()
}

#[test]
fn planar_surface_samples_exactly_with_both_samplers() {
    let f = ramp();
    assert_eq!(f.extent(), [8.0, 6.0]);
    for &(x, z) in &[(0.3, 0.7), (3.9, 1.1), (7.99, 5.99), (1.0, 3.0)] {
        assert!((f.height_at(x, z) - (x + 2.0 * z)).abs() < 1e-4);
        assert!((f.bilinear_height_at(x, z) - (x + 2.0 * z)).abs() < 1e-4);
        let n = f.normal_at(x, z);
        let expected = Vec3::new(-1.0, 1.0, -2.0).normalize();
        assert!(n.abs_diff_eq(expected, 1e-5), "{n}");
    }
    assert_eq!(f.height_range(), [0.0, 8.0 + 12.0]);
    // Clamped outside the extent.
    assert_eq!(f.height_at(-5.0, -5.0), 0.0);
}

#[test]
fn triangulation_uses_the_x0z1_x1z0_diagonal() {
    // One cell: only (x1, z1) is raised. On the diagonal u + v = 1 the height is 0 because
    // the diagonal joins (x0, z1) and (x1, z0); the opposite split would give 0.5.
    let f = Heightfield::from_heights(2, 2, 1.0, vec![0.0, 0.0, 0.0, 1.0]).unwrap();
    assert!(f.height_at(0.5, 0.5).abs() < 1e-6);
    assert!((f.height_at(0.75, 0.75) - 0.5).abs() < 1e-6);
    assert!((f.bilinear_height_at(0.5, 0.5) - 0.25).abs() < 1e-6);
}

#[test]
fn holes_and_layers_are_validated_and_counted() {
    let mut f = Heightfield::new(4, 4, 1.0).unwrap();
    assert!(f.set_hole(1, 1, true).unwrap());
    assert!(!f.set_hole(1, 1, true).unwrap());
    assert!(f.set_hole(3, 0, true).is_err());
    assert_eq!(f.hole_count(), 1);
    assert!(f.is_hole_at(1.5, 1.5));
    assert!(!f.is_hole_at(0.5, 1.5));
    assert!(f.any_hole(SampleRect::new([0, 0], [2, 2])));
    let grass = f
        .add_layer(TerrainLayer::new("grass", [0., 1., 0., 1.]))
        .unwrap();
    assert_eq!(f.layer_weight_at(grass, 1.0, 1.0), Some(0.0));
    assert!(f.add_layer(TerrainLayer::new("grass", [1.; 4])).is_err());
    f.set_sample_weights(0, 0, &[55, 200]).unwrap();
    assert!(f.set_sample_weights(0, 0, &[55, 199]).is_err());
    let w = f.layer_weight_at(grass, 0.0, 0.0).unwrap();
    assert!((w - 200.0 / 255.0).abs() < 1e-6);
    assert_eq!(f.sample_color(0, 0)[0], 55.0 / 255.0);
    assert!(Heightfield::new(1, 4, 1.0).is_err());
    assert!(Heightfield::new(4, 4, 0.0).is_err());
    assert!(Heightfield::from_heights(2, 2, 1.0, vec![0., f32::NAN, 0., 0.]).is_err());
}
