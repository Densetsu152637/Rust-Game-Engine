//! The parts of the contract that later nodes rely on: setting ranges, presets, atlas bindings
//! and error messages (`docs/decisions/lightmap-baker.md`). Expected values are literals or
//! exact integer and `f64` arithmetic, not the crate's own constants.
use engine_lightmap::{
    BakePreset, BakeSettings, BakeSide, LightmapError, Region, SkyMode, Uv2Problem,
};

/// Applies `change` to valid settings and returns the name of the rejected setting.
fn rejected(change: impl FnOnce(&mut BakeSettings)) -> Option<&'static str> {
    let mut settings = BakeSettings::default();
    change(&mut settings);
    match settings.validate() {
        Ok(()) => None,
        Err(LightmapError::Setting { name, message }) => {
            assert!(!message.is_empty());
            Some(name)
        }
        Err(other) => panic!("unexpected error {other}"),
    }
}

fn region(origin: [u32; 2], size: [u32; 2]) -> Region {
    Region {
        instance: 0,
        lightmap: 0,
        origin,
        size,
    }
}

/// What the shader reads back after `pack2x16unorm` and `unpack2x16unorm`.
fn unorm16(value: f32) -> f64 {
    (f64::from(value) * 65535.0).round() / 65535.0
}

#[test]
fn final_is_the_default_and_both_presets_are_valid() {
    let quality = BakeSettings {
        texels_per_metre: 8.0,
        samples: 256,
        bounces: 4,
        max_edge: 1024,
        padding: 2,
        sky: SkyMode::Baked,
        seed: 0,
        denoise: true,
        seams: false,
    };
    let draft = BakeSettings {
        texels_per_metre: 2.0,
        samples: 64,
        bounces: 2,
        ..quality.clone()
    };
    assert_eq!(BakeSettings::default(), quality);
    assert_eq!(BakeSettings::preset(BakePreset::Final), quality);
    assert_eq!(BakeSettings::preset(BakePreset::Draft), draft);
    quality.validate().unwrap();
    draft.validate().unwrap();
    assert_eq!(SkyMode::default(), SkyMode::Baked);
    assert_eq!(BakeSide::default(), BakeSide::Front);
}

#[test]
fn texel_density_is_limited_to_its_range() {
    for value in [0.01, 256.0] {
        assert_eq!(rejected(|s| s.texels_per_metre = value), None, "{value}");
    }
    let outside = [
        0.01_f32.next_down(),
        256.0_f32.next_up(),
        0.0,
        -8.0,
        f32::NAN,
        f32::INFINITY,
    ];
    for value in outside {
        assert_eq!(
            rejected(|s| s.texels_per_metre = value),
            Some("texels_per_metre"),
            "{value}"
        );
    }
}

#[test]
fn integer_settings_are_limited_to_their_ranges() {
    type Set = fn(&mut BakeSettings, u32);
    // Name, setter, accepted values, rejected values.
    let cases: [(&str, Set, &[u32], &[u32]); 4] = [
        (
            "samples",
            |s, v| s.samples = v,
            &[2, 16_384],
            &[0, 1, 3, 16_383, 16_385, 16_386],
        ),
        ("bounces", |s, v| s.bounces = v, &[1, 16], &[0, 17]),
        ("max_edge", |s, v| s.max_edge = v, &[64, 2048], &[63, 2049]),
        ("padding", |s, v| s.padding = v, &[1, 16], &[0, 17]),
    ];
    for (name, set, accepted, refused) in cases {
        for &value in accepted {
            assert_eq!(rejected(|s| set(s, value)), None, "{name} {value}");
        }
        for &value in refused {
            assert_eq!(rejected(|s| set(s, value)), Some(name), "{name} {value}");
        }
    }
}

#[test]
fn filters_and_sky_mode_are_not_range_errors() {
    assert_eq!(rejected(|s| s.denoise = false), None);
    assert_eq!(rejected(|s| s.denoise = true), None);
    assert_eq!(rejected(|s| s.seams = true), None);
    assert_eq!(rejected(|s| s.sky = SkyMode::Realtime), None);
    assert_eq!(rejected(|s| s.seed = u64::MAX), None);
}

#[test]
fn binding_returns_scale_then_offset_per_axis() {
    // 256 / 2048, 64 / 2048; 512 / 2048, 1024 / 2048.
    let (scale, offset) = region([512, 1024], [256, 64]).binding([2048, 2048]);
    assert_eq!(scale, [0.125, 0.031_25]);
    assert_eq!(offset, [0.25, 0.5]);
    // A trimmed map with different edges: 500 / 1000, 320 / 640; 250 / 1000, 160 / 640.
    let (scale, offset) = region([250, 160], [500, 320]).binding([1000, 640]);
    assert_eq!(scale, [0.5, 0.5]);
    assert_eq!(offset, [0.25, 0.25]);
    // The whole map.
    let (scale, offset) = region([0, 0], [300, 7]).binding([300, 7]);
    assert_eq!((scale, offset), ([1.0, 1.0], [0.0, 0.0]));
}

#[test]
fn every_region_of_a_2048_map_survives_16_bit_storage() {
    const STEP: f64 = 1.0 / 65535.0;
    for origin in 0..2048_u32 {
        for size in 1..=2048 - origin {
            // The second axis holds the same span measured from the far edge.
            let mirrored = 2048 - origin - size;
            let (scale, offset) = region([origin, mirrored], [size, size]).binding([2048, 2048]);
            for (axis, start) in [origin, mirrored].into_iter().enumerate() {
                let (scale, offset) = (scale[axis], offset[axis]);
                assert!(f64::from(scale) >= STEP);
                assert!(offset + scale <= 1.0, "{start}+{size}");
                assert!((unorm16(scale) - f64::from(size) / 2048.0).abs() <= STEP);
                assert!((unorm16(offset) - f64::from(start) / 2048.0).abs() <= STEP);
            }
        }
    }
}

#[test]
fn regions_that_touch_the_far_edge_of_a_trimmed_map_stay_inside() {
    // Neither fraction is exact here, so their rounding errors could add up.
    for edge in (4..=2048_u32).step_by(11) {
        for origin in 0..edge {
            let size = edge - origin;
            let (scale, offset) = region([origin, 0], [size, edge]).binding([edge, edge]);
            assert!(offset[0] + scale[0] <= 1.0, "{origin}+{size} of {edge}");
            assert_eq!((scale[1], offset[1]), (1.0, 0.0));
        }
    }
}

#[test]
fn errors_name_what_failed() {
    let cases = [
        (
            LightmapError::MissingUv2 {
                entities: vec!["floor".into(), "wall".into()],
            },
            "no second UV set: floor, wall",
        ),
        (
            LightmapError::InvalidUv2 {
                entity: "floor".into(),
                problem: Uv2Problem::Overlap { texels: 3 },
            },
            "floor: invalid second UV set: Overlap { texels: 3 }",
        ),
        (
            LightmapError::Limit {
                what: "receivers",
                value: 4097,
                max: 4096,
            },
            "receivers: 4097 exceeds the limit 4096",
        ),
        (
            LightmapError::Unsupported("denoise"),
            "not supported yet: denoise",
        ),
    ];
    for (error, message) in cases {
        assert_eq!(error.to_string(), message);
    }
}
