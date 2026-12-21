use super::*;
use crate::lights::{CascadeSettings, Light, LightKind, MAX_LIGHTS, ShadowFilter, ShadowSettings};
use crate::view::ViewId;

fn view() -> ViewData {
    let projection = glam::camera::rh::proj::directx::perspective(1.2, 16.0 / 9.0, 0.1, 500.0);
    ViewData::new(
        ViewId::MAIN,
        Mat4::from_translation(Vec3::new(0.0, 2.0, 0.0)),
        projection,
        [320, 180],
        [320, 180],
    )
    .unwrap()
}

fn frame<'a>(view: &'a ViewData, lights: &'a LightList) -> LightingFrame<'a> {
    LightingFrame {
        view,
        lights,
        shadows: true,
        clusters: true,
        atlas: ShadowAtlasConfig::default(),
    }
}

#[test]
fn frustum_culling_drops_only_invisible_local_lights() {
    let view = view();
    let lights = LightList {
        lights: vec![
            Light::point(Vec3::new(0.0, 2.0, -10.0), Vec3::ONE, 10.0, 2.0),
            Light::point(Vec3::new(0.0, 2.0, 10.0), Vec3::ONE, 10.0, 2.0),
            Light::point(Vec3::new(0.0, 2.0, 3.0), Vec3::ONE, 10.0, 5.0),
            Light::point(Vec3::new(0.0, 2.0, -10.0), Vec3::ONE, 0.0, 2.0),
            Light::directional(Vec3::NEG_Y, Vec3::ONE, 3.0),
        ],
    };
    let plan = plan_lights(&frame(&view, &lights)).unwrap();
    let r = &plan.report;
    assert_eq!(
        (r.submitted, r.culled, r.directional, r.local),
        (5, 2, 1, 2)
    );
    assert_eq!(r.clustered, 2);
    assert_eq!(plan.directional, 1);
    assert_eq!(plan.lights[0].kind, LightKind::Directional as u32);
    assert_eq!(plan.lights.len(), 3);
}

#[test]
fn the_light_budget_keeps_the_nearest_lights() {
    let view = view();
    let lights = LightList {
        lights: (0..MAX_LIGHTS + 10)
            .map(|i| {
                Light::point(
                    Vec3::new(0.0, 2.0, -1.0 - i as f32 * 0.01),
                    Vec3::ONE,
                    1.0,
                    0.5,
                )
            })
            .collect(),
    };
    let plan = plan_lights(&frame(&view, &lights)).unwrap();
    assert_eq!(plan.lights.len(), MAX_LIGHTS);
    assert_eq!(plan.report.over_budget, 10);
    assert!(plan.report.overflow[0].contains("budget"));
    // The farthest were dropped.
    let farthest = plan
        .lights
        .iter()
        .map(|l| -l.position[2])
        .fold(0.0, f32::max);
    assert!(farthest < 1.0 + MAX_LIGHTS as f32 * 0.01);
}

#[test]
fn shadows_are_packed_and_overflow_is_reported() {
    let view = view();
    let shadow = ShadowSettings {
        resolution: 2048,
        ..Default::default()
    };
    let lights = LightList {
        lights: vec![
            Light::directional(Vec3::new(0.2, -1.0, 0.1), Vec3::ONE, 3.0).with_shadow(
                ShadowSettings {
                    resolution: 2048,
                    cascades: CascadeSettings {
                        count: 4,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ),
            Light::point(Vec3::new(0.0, 2.0, -5.0), Vec3::ONE, 10.0, 4.0).with_shadow(shadow),
            Light::spot(
                Vec3::new(1.0, 3.0, -4.0),
                Vec3::NEG_Y,
                Vec3::ONE,
                10.0,
                6.0,
                0.3,
                0.5,
            )
            .with_shadow(ShadowSettings {
                resolution: 512,
                filter: ShadowFilter::Pcss {
                    source_size: 0.1,
                    max_radius: 16,
                },
                ..Default::default()
            }),
        ],
    };
    let mut f = frame(&view, &lights);
    f.atlas = ShadowAtlasConfig {
        page_size: 4096,
        max_pages: 2,
    };
    let plan = plan_lights(&f).unwrap();
    let r = &plan.report;
    // 4 cascades of 2048^2 fill one page; 6 faces of 2048^2 need 1.5
    // pages, so the point light is dropped and the spot fits.
    assert_eq!(r.shadowed_lights, 2, "{r:?}");
    assert_eq!(r.shadow_views, 5);
    assert_eq!(r.shadow_dropped, 1);
    assert!(r.overflow[0].contains("atlas"), "{:?}", r.overflow);
    assert_eq!(r.atlas_pages, 2);
    assert_eq!(plan.lights[0].shadow_index, 0);
    let point = plan.lights.iter().find(|l| l.kind == 1).unwrap();
    assert_eq!(point.shadow_index, -1);
    let spot = plan.lights.iter().find(|l| l.kind == 2).unwrap();
    assert_eq!(spot.shadow_index, 4);
    assert_eq!(plan.shadows[4].sampling[0], 2.0, "pcss");
    // Cascade splits are increasing and reach the max distance.
    let splits: Vec<f32> = plan.shadows[..4].iter().map(|s| s.range[3]).collect();
    assert!(splits.windows(2).all(|w| w[0] < w[1]));
    assert!((splits[3] - 100.0).abs() < 1e-3);
    assert_eq!(plan.draws.len(), 5);
    for (index, draw) in plan.draws.iter().enumerate() {
        assert_eq!(draw.index as usize, index);
        assert_eq!(
            draw.view.clip_from_world.to_cols_array_2d(),
            plan.shadows[index].clip_from_world
        );
        assert_eq!(draw.light_kind, lights.lights[draw.light_index].kind());
        assert_eq!(
            plan.lights[draw.light_slot as usize].kind,
            draw.light_kind as u32
        );
    }
    assert_eq!(
        plan.draws
            .iter()
            .take(4)
            .map(|v| v.view_index)
            .collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
    assert_eq!(plan.draws[4].light_index, 2);
    assert_eq!(plan.draws[4].view_index, 0);

    let mut disabled = frame(&view, &lights);
    disabled.shadows = false;
    let plan = plan_lights(&disabled).unwrap();
    assert!(plan.lights.iter().all(|l| l.shadow_index == -1));
    assert!(!plan.report.shadows_enabled);
    assert!(plan.draws.is_empty());
}

#[test]
fn the_cluster_header_slices_up_to_the_farthest_light() {
    let view = view();
    let lights = LightList {
        lights: vec![Light::point(
            Vec3::new(0.0, 2.0, -20.0),
            Vec3::ONE,
            1.0,
            5.0,
        )],
    };
    let plan = plan_lights(&frame(&view, &lights)).unwrap();
    let dims: &[u32] = bytemuck::cast_slice(&plan.header[0..16]);
    let depth: &[f32] = bytemuck::cast_slice(&plan.header[16..32]);
    let params: &[u32] = bytemuck::cast_slice(&plan.header[48..64]);
    assert_eq!(dims, [16, 9, 24, MAX_LIGHTS_PER_CLUSTER]);
    assert!((depth[0] - 0.1).abs() < 1e-4 && (depth[1] - 25.0).abs() < 1e-3);
    // Slice of a depth: log(d) * scale + bias spans 0..24 over near..far.
    let slice = |d: f32| d.ln() * depth[2] + depth[3];
    assert!(slice(0.1).abs() < 1e-3 && (slice(25.0) - 24.0).abs() < 1e-3);
    assert_eq!(params, [0, 0, 1, 0]);
    let mut all = frame(&view, &lights);
    all.clusters = false;
    let plan = plan_lights(&all).unwrap();
    assert_eq!(bytemuck::cast_slice::<u8, u32>(&plan.header[48..52])[0], 1);
    assert_eq!(plan.report.cluster_mode, ClusterMode::AllLights);
    assert_eq!(plan.report.clustered, 0);
}
