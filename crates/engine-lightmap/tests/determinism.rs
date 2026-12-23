//! Repeatable results, cancelling, unusual geometry and input that no bake should trust.
mod common;

use common::{
    Quad, add, baked, cuboid, empty, floor, form_factor, light, matte, receive, region, settings,
    try_bake, unlit,
};
use engine_bvh::math::Aabb;
use engine_bvh::{BuildError, MESH_MAX_LEAF};
use engine_lightmap::{
    AtlasPlan, BakeControl, BakeInput, BakeLightShape, BakeMesh, BakeOutput, BakePhase,
    BakeProgress, BakeSettings, BakeSide, BakeTexture, LightmapError, Sky, bake, plan,
};
use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

/// A scene with several regions and tiles, every light and more than four of them, a crate with
/// invalid texels, a sky and an unlit panel.
fn mixed_scene() -> BakeInput {
    let mut input = empty(Sky::Constant([0.3, 0.4, 0.5]));
    let ground = floor([-2.0, 2.0], [-2.0, 2.0], 0.0);
    let ground = add(&mut input, "ground", ground.mesh(), matte([0.6, 0.5, 0.4]));
    receive(&mut input, ground, 24, 16.0, BakeSide::Front);
    let wall = Quad {
        corner: [-2.0, 0.0, -2.0],
        u: [4.0, 0.0, 0.0],
        v: [0.0, 3.0, 0.0],
    };
    let wall = add(&mut input, "wall", wall.mesh(), matte([0.4, 0.6, 0.5]));
    receive(&mut input, wall, 9, 12.0, BakeSide::Front);
    let cargo = cuboid([0.0, 0.0, 0.0], [1.0, 1.0, 1.0], true);
    add(&mut input, "crate", cargo, matte([0.5; 3]));
    let panel = floor([-1.5, -0.5], [-0.5, 0.5], 2.0);
    add(&mut input, "panel", panel.mesh(), unlit([0.9, 0.6, 0.3]));
    let position = [1.5, 1.5, 1.5];
    let direction = [0.0, 0.0, -1.0];
    let shapes = [
        BakeLightShape::Directional {
            toward: [0.0, 0.6, 0.8],
        },
        BakeLightShape::Point {
            position,
            range: 6.0,
        },
        BakeLightShape::Point {
            position: [-1.0, 1.0, 1.0],
            range: 4.0,
        },
        BakeLightShape::Spot {
            position,
            direction,
            range: 8.0,
            cos_inner: 0.9,
            cos_outer: 0.7,
        },
        BakeLightShape::Rectangle {
            center: position,
            direction,
            tangent: [1.0, 0.0, 0.0],
            half_size: [0.5, 0.25],
            range: 8.0,
            two_sided: true,
        },
    ];
    input.lights = shapes.map(|shape| light(shape, [2.0, 1.5, 1.0])).to_vec();
    input
}

fn bake_on(input: &BakeInput, settings: &BakeSettings, threads: usize) -> BakeOutput {
    try_bake(input, settings, threads, &AtomicBool::new(false), &|_| {}).unwrap()
}

fn bits(output: &BakeOutput) -> Vec<u32> {
    let pixels = output.maps.iter().flat_map(|map| map.pixels.as_flattened());
    pixels.map(|value| value.to_bits()).collect()
}

#[test]
fn one_and_eight_threads_give_the_same_bytes() {
    let input = mixed_scene();
    for denoise in [false, true] {
        let settings = BakeSettings {
            denoise,
            ..settings(64, 3)
        };
        assert_repeatable(&input, settings);
    }
}

fn assert_repeatable(input: &BakeInput, settings: BakeSettings) {
    let one = bake_on(input, &settings, 1);
    // 576 texels of the floor are three tiles. Some texels are filled.
    assert_eq!(one.stats.covered_texels, 24 * 24 + 9 * 9);
    assert!(one.stats.filled_texels > 0 && one.stats.noise > 0.0);
    for _ in 0..3 {
        let eight = bake_on(input, &settings, 8);
        assert_eq!(bits(&one), bits(&eight));
        assert_eq!(one, eight);
    }
    let other_seed = BakeSettings {
        seed: 1,
        ..settings
    };
    assert_ne!(bits(&one), bits(&bake_on(input, &other_seed, 8)));
}

#[test]
fn progress_reaches_the_end_of_every_phase() {
    let ends = [0, 1, 2].map(|_| (AtomicU64::new(0), AtomicU64::new(0)));
    let input = mixed_scene();
    let output = try_bake(
        &input,
        &settings(8, 1),
        4,
        &AtomicBool::new(false),
        &|progress| {
            let phase = match progress.phase {
                BakePhase::Prepare => 0,
                BakePhase::Trace => 1,
                _ => 2,
            };
            assert!(progress.done <= progress.total);
            ends[phase].0.fetch_max(progress.done, Ordering::Relaxed);
            ends[phase].1.fetch_max(progress.total, Ordering::Relaxed);
        },
    )
    .unwrap();
    let ends = ends.map(|(done, total)| (done.into_inner(), total.into_inner()));
    // The scene and two regions, every texel, and two regions.
    let texels = output.stats.covered_texels;
    assert_eq!(ends, [(3, 3), (texels, texels), (2, 2)]);
}

/// The denoiser takes longer than the trace in a bake with many texels. So it shows how far it is, and
/// a cancel does not wait for its end.
#[test]
fn the_denoiser_shows_its_progress_and_stops_when_cancelled() {
    let input = mixed_scene();
    let denoised = BakeSettings {
        denoise: true,
        ..settings(8, 1)
    };
    let done = std::sync::Mutex::new(Vec::new());
    let output = try_bake(&input, &denoised, 4, &AtomicBool::new(false), &|progress| {
        if progress.phase == BakePhase::Filter {
            assert!(progress.done <= progress.total);
            let permille = progress.done * 1000 / progress.total;
            done.lock().unwrap().push(permille);
        }
    });
    output.unwrap();
    let done = done.into_inner().unwrap();
    assert_eq!(done.first(), Some(&0));
    assert_eq!(done.last(), Some(&1000));
    for step in done.windows(2) {
        assert!((step[0]..=step[0] + 50).contains(&step[1]), "{step:?}");
    }

    let cancel = AtomicBool::new(false);
    let result = try_bake(&input, &denoised, 4, &cancel, &|progress| {
        if progress.phase == BakePhase::Filter && progress.done > 0 {
            assert!(!cancel.load(Ordering::Relaxed), "stops at the next step");
            cancel.store(true, Ordering::Relaxed);
        }
    });
    assert_eq!(result, Err(LightmapError::Cancelled));
}

fn never(_: BakeProgress) {
    panic!("the bake started");
}

/// The whole bake would trace at least 657 * 16384 * 2 rays, and the cancelled one stops within a
/// path. The test does not measure time, but it would run for minutes without the check.
#[test]
fn a_cancelled_bake_returns_the_error() {
    let input = mixed_scene();
    let costly = settings(16_384, 16);
    for threads in [1, 8] {
        let cancel = AtomicBool::new(true);
        let result = try_bake(&input, &costly, threads, &cancel, &never);
        assert_eq!(result, Err(LightmapError::Cancelled));

        // Set from another thread, while the first tiles are traced.
        let cancel = AtomicBool::new(false);
        let tracing = AtomicBool::new(false);
        let result = std::thread::scope(|scope| {
            scope.spawn(|| {
                while !tracing.load(Ordering::Acquire) {
                    std::thread::yield_now();
                }
                cancel.store(true, Ordering::Relaxed);
            });
            let result = try_bake(&input, &costly, threads, &cancel, &|progress| {
                if progress.phase == BakePhase::Trace {
                    tracing.store(true, Ordering::Release);
                }
            });
            // The other thread must not wait for ever if the bake failed early.
            tracing.store(true, Ordering::Release);
            result
        });
        assert_eq!(result, Err(LightmapError::Cancelled));
    }
}

#[test]
fn a_filter_that_does_not_exist_yet_fails_before_the_trace() {
    let input = mixed_scene();
    let costly = settings(16_384, 16);
    let run =
        |settings: &BakeSettings| try_bake(&input, settings, 1, &AtomicBool::new(false), &never);
    let seams = BakeSettings {
        seams: true,
        ..costly
    };
    assert_eq!(run(&seams), Err(LightmapError::Unsupported("seams")));
}

/// Tiny triangles whose distance from the origin shrinks 18 times with each one, along x and along
/// y. A bin of the shared builder is a 16th of its node, so all triangles but the farthest fall
/// into the first one, and every level of the tree splits off a single triangle.
fn deep_mesh() -> BakeMesh {
    let mut mesh = cuboid([0.0; 3], [1.0; 3], true);
    mesh.positions.clear();
    mesh.indices.clear();
    let mut triangle = |at: [f32; 3], size: f32| {
        let first = mesh.positions.len() as u32;
        let [x, y, z] = at;
        mesh.positions
            .extend([at, [x, y + size, z], [x, y, z + size]]);
        mesh.indices.extend([first, first + 1, first + 2]);
    };
    let mut distance = 1.0_f32;
    for _ in 0..29 {
        // 2^-140, a subnormal number.
        triangle([distance, 0.0, 0.0], f32::from_bits(1 << 9));
        triangle([0.0, distance, 0.0], distance / 64.0);
        distance /= 18.0;
    }
    mesh.uv = vec![[0.0; 2]; mesh.positions.len()];
    mesh.colors = vec![[1.0; 3]; mesh.positions.len()];
    mesh
}

/// The shared builder stops at 48 levels. The bake then uses its own tree, which has to find the
/// same surfaces: here the panel above the floor, whose light has a closed form.
#[test]
fn a_mesh_deeper_than_48_levels_bakes() {
    let deep = deep_mesh();
    let bounds: Vec<Aabb> = deep
        .indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|corners| {
            let mut bounds = Aabb::EMPTY;
            for &corner in corners {
                bounds.grow(deep.positions[corner as usize]);
            }
            bounds
        })
        .collect();
    let (mut nodes, mut order, mut work) = (Vec::new(), Vec::new(), 0);
    let shared = engine_bvh::build(
        &bounds,
        MESH_MAX_LEAF,
        0,
        &mut nodes,
        &mut order,
        &mut work,
        u64::MAX,
    );
    assert_eq!(
        shared,
        Err(BuildError::Depth),
        "the mesh is too shallow to test the fallback"
    );

    let mut input = empty(Sky::None);
    // The floor and the panel are symmetric about the origin, so the scene keeps its coordinates,
    // and the smallest distances survive.
    let ground = floor([-1.5, 1.5], [-1.5, 1.5], -1.25);
    let receiver = add(&mut input, "a", ground.mesh(), matte([0.5; 3]));
    receive(&mut input, receiver, 8, 9.0, BakeSide::Front);
    add(&mut input, "b", deep, matte([0.0; 3]));
    let panel = floor([-1.5, 1.5], [-1.5, 1.5], 1.25);
    add(&mut input, "c", panel.mesh(), unlit([1.0; 3]));
    let output = baked(&input, &settings(4096, 1));
    let (edge, texels) = region(&output, receiver);
    for (index, texel) in texels.iter().enumerate() {
        let [x, _, z] = ground.texel(edge, index % edge, index / edge);
        let expected = form_factor([x, z], [-1.5, 1.5], [-1.5, 1.5], 2.5);
        let error = (texel[0] - expected).abs();
        assert!(
            error <= 0.04 * expected,
            "texel {index}: {} for {expected}",
            texel[0]
        );
    }
}

/// Values at the ends of the range of `f32` and lights in awkward places: the maps stay finite and
/// within the range of the format.
#[test]
fn extreme_values_stay_finite() {
    let mut input = mixed_scene();
    input.sky = Sky::Constant([f32::MAX; 3]);
    input.instances[0].material.tint = [f32::MAX, 1.0, -1.0];
    input.meshes[1].colors = vec![[f32::MAX, -f32::MAX, 1.0]; 4];
    input.instances[3].material.tint = [f32::MAX; 3];
    let wide = f32::MAX;
    let tiny = f32::MIN_POSITIVE;
    let (direction, tangent) = ([0.0, 0.0, -1.0], [1.0, 0.0, 0.0]);
    let shapes = [
        // On the wall, on the floor, and too far away for the square of its distance.
        BakeLightShape::Point {
            position: [0.0, 1.0, -2.0],
            range: wide,
        },
        BakeLightShape::Point {
            position: [0.0; 3],
            range: tiny,
        },
        BakeLightShape::Point {
            position: [1.0e30, 1.0e30, 0.0],
            range: wide,
        },
        BakeLightShape::Spot {
            position: [0.0, 1.0, 0.0],
            direction,
            range: wide,
            cos_inner: 0.5,
            cos_outer: 0.5,
        },
        BakeLightShape::Rectangle {
            center: [0.0, 1.0, -2.0],
            direction,
            tangent,
            half_size: [wide, tiny],
            range: wide,
            two_sided: true,
        },
        BakeLightShape::Directional {
            toward: [1.0e-20, 1.0, 0.0],
        },
    ];
    for count in [3, shapes.len()] {
        input.lights = shapes[..count]
            .iter()
            .map(|shape| light(*shape, [f32::MAX, 1.0, 0.0]))
            .collect();
        for denoise in [false, true] {
            let settings = BakeSettings {
                denoise,
                ..settings(64, 16)
            };
            let output = bake_on(&input, &settings, 4);
            for value in output.maps.iter().flat_map(|map| map.pixels.as_flattened()) {
                assert!((0.0..=65_504.0).contains(value), "{value}");
            }
            assert!(output.stats.noise.is_finite());
        }
    }
}

#[test]
fn bad_input_is_an_error() {
    type Change = fn(&mut BakeInput);
    // What is wrong, the change, and the entity that the error names.
    let cases: [(&str, Change, &str); 10] = [
        (
            "light",
            |input| input.lights[1].intensity[0] = f32::NAN,
            "light",
        ),
        (
            "negative light",
            |input| input.lights[1].intensity[2] = -1.0,
            "light",
        ),
        (
            "light direction",
            |input| input.lights[0].shape = BakeLightShape::Directional { toward: [0.0; 3] },
            "light",
        ),
        (
            "sky",
            |input| input.sky = Sky::Constant([0.0, f32::INFINITY, 0.0]),
            "sky",
        ),
        (
            "cube",
            |input| {
                input.sky = Sky::Cube {
                    edge: 2,
                    faces: [0, 1, 2, 3, 4, 5].map(|_| vec![[1.0; 3]; 3]),
                    rotation: [0.0, 0.0, 0.0, 1.0],
                    intensity: 1.0,
                };
            },
            "sky",
        ),
        (
            "texture",
            |input| input.instances[2].material.base_color = Some(0),
            "crate",
        ),
        (
            "texture size",
            |input| {
                input.textures.push(BakeTexture {
                    size: [u32::MAX; 2],
                    pixels: vec![0; 4],
                });
                input.instances[3].material.metallic_roughness = Some(0);
            },
            "panel",
        ),
        ("index", |input| input.meshes[2].indices[4] = 24, "crate"),
        (
            "position",
            |input| input.meshes[3].positions[0][1] = f32::NAN,
            "panel",
        ),
        // The scene is as wide as that, so its centre is far from every triangle, and the first one
        // is named. The step between `f64` numbers is 0.12 mm there, so the panel keeps its area.
        (
            "distance",
            |input| input.instances[3].world_from_local[3][0] = 1.0e12,
            "ground",
        ),
    ];
    for (name, change, expected) in cases {
        let mut input = mixed_scene();
        change(&mut input);
        match try_bake(&input, &settings(2, 1), 1, &AtomicBool::new(false), &|_| {}) {
            Err(LightmapError::Input { entity, message }) => {
                assert_eq!(entity, expected, "{name}: {message}");
            }
            other => panic!("{name}: {other:?}"),
        }
    }
}

/// At 10^20 m, the step between `f64` numbers is 2^66 / 2^52 = 16384 m. The corners of the panel fall
/// together, so its two triangles have no area. They are left out and counted like any such
/// triangle, and the scene is not wider for them.
#[test]
fn a_triangle_that_collapses_far_away_is_dropped_and_counted() {
    let mut input = mixed_scene();
    input.instances[3].world_from_local[3][0] = 1.0e20;
    let far = bake_on(&input, &settings(2, 1), 1);
    assert_eq!(far.stats.dropped_triangles, 2);
    input.instances.pop();
    let without = bake_on(&input, &settings(2, 1), 1);
    assert_eq!(bits(&far), bits(&without));
}

#[test]
fn a_plan_or_control_that_does_not_fit_is_an_error() {
    let input = mixed_scene();
    let settings = settings(2, 1);
    let good = plan(&input, &settings, u64::MAX).unwrap();
    let cancel = AtomicBool::new(false);
    let run = |input: &BakeInput, plan: &AtlasPlan, threads: usize| {
        let control = BakeControl {
            threads: NonZeroUsize::new(threads).unwrap(),
            cancel: &cancel,
            progress: &|_| {},
        };
        bake(input, &settings, plan, &control)
    };
    assert!(run(&input, &good, 256).is_ok());
    assert!(matches!(
        run(&input, &good, 257),
        Err(LightmapError::Setting {
            name: "threads",
            ..
        })
    ));

    let is_input = |result: engine_lightmap::Result<BakeOutput>| {
        matches!(result, Err(LightmapError::Input { .. }))
    };
    let mut outside = good.clone();
    outside.regions[1].origin[0] = u32::MAX;
    assert!(is_input(run(&input, &outside, 1)));
    let mut no_map = good.clone();
    no_map.regions[0].lightmap = 7;
    assert!(is_input(run(&input, &no_map, 1)));
    // Each region lies in the map, but together they hold more texels than it.
    let mut overlapping = good.clone();
    let shared = overlapping.regions[0].lightmap;
    assert_eq!(overlapping.regions[1].lightmap, shared);
    overlapping.regions[0].origin = [0, 0];
    overlapping.regions[0].size = overlapping.map_sizes[shared];
    assert!(is_input(run(&input, &overlapping, 1)));
    let mut missing = good.clone();
    missing.regions.pop();
    assert!(is_input(run(&input, &missing, 1)));
    let mut huge = good.clone();
    huge.map_sizes[0] = [u32::MAX; 2];
    assert!(matches!(
        run(&input, &huge, 1),
        Err(LightmapError::Limit { .. })
    ));

    let mut changed = input.clone();
    changed.meshes[0].uv2[0] = [f32::NAN, 0.0];
    assert!(matches!(
        run(&changed, &good, 1),
        Err(LightmapError::InvalidUv2 { .. })
    ));
    let mut crowded = input.clone();
    crowded.lights = vec![input.lights[0].clone(); 1025];
    assert!(matches!(
        run(&crowded, &good, 1),
        Err(LightmapError::Limit {
            value: 1025,
            max: 1024,
            ..
        })
    ));
}
