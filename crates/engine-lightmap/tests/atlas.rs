//! From a second UV set to regions, texels and filled gaps (`docs/decisions/lightmap-baker.md`,
//! decisions 3 and 6). Expected values are worked out by hand from the texel convention of the
//! renderer: UV 0 and 1 are the outer edges of a region, v = 0 is its top row, and the centre of
//! texel `i` lies at `(i + 0.5) / size`. Most coordinates are binary fractions, so they are exact.
use engine_lightmap::dilate::dilate;
use engine_lightmap::texels::{Texel, texels};
use engine_lightmap::{
    AtlasPlan, BakeInput, BakeInstance, BakeMaterial, BakeMesh, BakeReceiver, BakeSettings,
    BakeSide, BakeWarning, LightmapError, LightmapImage, Region, Sky, Uv2Problem, plan,
};
use glam::Vec3;

const NO_BUDGET_LIMIT: u64 = u64::MAX;
const IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// A rectangle in the UV plane: left, top, right, bottom.
type UvRect = [f32; 4];

fn mesh(positions: Vec<[f32; 3]>, uv2: Vec<[f32; 2]>, indices: Vec<u32>) -> BakeMesh {
    BakeMesh {
        normals: Vec::new(),
        uv: vec![[0.0, 0.0]; positions.len()],
        colors: vec![[1.0, 1.0, 1.0]; positions.len()],
        positions,
        uv2,
        indices,
    }
}

/// Horizontal rectangles of the given x and z size, 100 m above each other. u runs along x and v
/// along z. Each is a chart of its own with the triangles (0, 1, 2) and (0, 2, 3) of its corners:
/// left top, right top, right bottom, left bottom.
fn sheets(parts: &[([f32; 2], UvRect)]) -> BakeMesh {
    let mut sheets = mesh(Vec::new(), Vec::new(), Vec::new());
    for (index, &([x, z], [left, top, right, bottom])) in parts.iter().enumerate() {
        let y = index as f32 * 100.0;
        let first = 4 * index as u32;
        let corners = [[0.0, y, 0.0], [x, y, 0.0], [x, y, z], [0.0, y, z]];
        sheets.positions.extend(corners);
        sheets
            .uv2
            .extend([[left, top], [right, top], [right, bottom], [left, bottom]]);
        sheets
            .indices
            .extend([0, 1, 2, 0, 2, 3].map(|corner| first + corner));
    }
    sheets.uv = vec![[0.0, 0.0]; sheets.positions.len()];
    sheets.colors = vec![[1.0, 1.0, 1.0]; sheets.positions.len()];
    sheets
}

/// A rectangle whose UV2 fills the region.
fn sheet(x: f32, z: f32) -> BakeMesh {
    sheets(&[([x, z], [0.0, 0.0, 1.0, 1.0])])
}

fn instance(entity: &str, mesh: usize) -> BakeInstance {
    BakeInstance {
        entity: entity.to_owned(),
        mesh,
        world_from_local: IDENTITY,
        material: BakeMaterial {
            tint: [1.0, 1.0, 1.0],
            base_color: None,
            metallic: 0.0,
            metallic_roughness: None,
            unlit: false,
            cast_shadows: true,
        },
        receiver: Some(BakeReceiver {
            density: 1.0,
            side: BakeSide::Front,
            seed: 0,
        }),
    }
}

/// One receiver per mesh, named `e0000`, `e0001` and so on.
fn input(meshes: Vec<BakeMesh>) -> BakeInput {
    let instances = (0..meshes.len())
        .map(|index| instance(&format!("e{index:04}"), index))
        .collect();
    BakeInput {
        meshes,
        textures: Vec::new(),
        instances,
        lights: Vec::new(),
        sky: Sky::None,
    }
}

fn settings(texels_per_metre: f32) -> BakeSettings {
    BakeSettings {
        texels_per_metre,
        ..BakeSettings::default()
    }
}

/// Plans one mesh at 1 texel per metre.
fn plan_one(mesh: BakeMesh) -> Result<AtlasPlan, LightmapError> {
    plan(&input(vec![mesh]), &settings(1.0), NO_BUDGET_LIMIT)
}

fn planned_texels(input: &BakeInput) -> Vec<Texel> {
    let plan = plan(input, &settings(1.0), NO_BUDGET_LIMIT).unwrap();
    texels(input, &plan.regions[0])
}

fn uv2_problem(result: Result<AtlasPlan, LightmapError>) -> (String, Uv2Problem) {
    match result {
        Err(LightmapError::InvalidUv2 { entity, problem }) => (entity, problem),
        other => panic!("expected an invalid UV2, got {other:?}"),
    }
}

fn fitting_density(result: Result<AtlasPlan, LightmapError>) -> Option<f32> {
    match result {
        Err(LightmapError::AtlasFull { fitting_density }) => fitting_density,
        other => panic!("expected a full atlas, got {other:?}"),
    }
}

// Sizes and packing

#[test]
fn a_region_has_the_size_that_the_density_asks_for() {
    let size = |mesh: BakeMesh, density: f32| {
        let plan = plan(&input(vec![mesh]), &settings(density), NO_BUDGET_LIMIT).unwrap();
        assert_eq!(plan.map_sizes, [plan.regions[0].size]);
        plan.regions[0].size
    };
    assert_eq!(size(sheet(1.0, 1.0), 8.0), [8, 8]);
    // sqrt(6) * 8 = 19.6
    assert_eq!(size(sheet(2.0, 3.0), 8.0), [20, 20]);
    // The chart fills a quarter of the UV plane: sqrt(6 / 0.25) * 8 = 39.2
    let quarter = sheets(&[([2.0, 3.0], [0.5, 0.0, 1.0, 0.5])]);
    assert_eq!(size(quarter, 8.0), [40, 40]);
    // Never below 4 texels.
    assert_eq!(size(sheet(1.0, 1.0), 0.01), [4, 4]);
}

#[test]
fn transform_and_receiver_density_scale_a_region() {
    let mut scene = input(vec![sheet(1.0, 1.0)]);
    // 4 m along x and 9 m along z: sqrt(36) = 6 texels, times 1.5.
    scene.instances[0].world_from_local = [
        [4.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 9.0, 0.0],
        [7.0, -3.0, 5.0, 1.0],
    ];
    scene.instances[0].receiver.as_mut().unwrap().density = 1.5;
    let plan = plan(&scene, &settings(1.0), NO_BUDGET_LIMIT).unwrap();
    assert_eq!(plan.regions[0].size, [9, 9]);
}

#[test]
fn regions_are_placed_by_size_and_keep_their_padding() {
    // The smaller region comes first in the input and second in the map. Between them lie 2
    // texels of padding for each. No padding is spent on the border of the map.
    let plan = plan(
        &input(vec![sheet(4.0, 4.0), sheet(8.0, 8.0)]),
        &settings(1.0),
        NO_BUDGET_LIMIT,
    )
    .unwrap();
    let region = |instance, origin, size| Region {
        instance,
        lightmap: 0,
        origin,
        size,
    };
    assert_eq!(
        plan.regions,
        [region(0, [12, 0], [4, 4]), region(1, [0, 0], [8, 8])]
    );
    assert_eq!(plan.map_sizes, [[16, 8]]);
    assert_eq!(plan.warnings, []);
}

#[test]
fn full_maps_are_followed_by_new_ones_in_entity_order() {
    let mut settings = settings(1.0);
    settings.max_edge = 64;
    let scene = |count| input(vec![sheet(64.0, 64.0); count]);
    let plan_8 = plan(&scene(8), &settings, NO_BUDGET_LIMIT).unwrap();
    assert_eq!(plan_8.map_sizes, [[64, 64]; 8]);
    let maps: Vec<usize> = plan_8
        .regions
        .iter()
        .map(|region| region.lightmap)
        .collect();
    assert_eq!(maps, [0, 1, 2, 3, 4, 5, 6, 7]);
    assert!(fitting_density(plan(&scene(9), &settings, NO_BUDGET_LIMIT)).is_some());
}

#[test]
fn only_receivers_get_a_region() {
    let mut scene = input(vec![sheet(8.0, 8.0), sheet(8.0, 8.0)]);
    scene.instances[0].receiver = None;
    // Such an instance needs no second UV set.
    scene.meshes[0].uv2.clear();
    let first = plan(&scene, &settings(1.0), NO_BUDGET_LIMIT).unwrap();
    assert_eq!(first.regions.len(), 1);
    assert_eq!(first.regions[0].instance, 1);
    scene.instances[1].receiver = None;
    let none = plan(&scene, &settings(1.0), 0).unwrap();
    assert_eq!((none.regions.len(), none.map_sizes.len()), (0, 0));
}

/// A small generator (SplitMix64), so that the sets are the same in every run.
struct Random(u64);

impl Random {
    fn draw(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn within(&mut self, low: u32, high: u32) -> u32 {
        low + (self.draw() % u64::from(high - low + 1)) as u32
    }
}

/// Free texels between two regions: the larger of the gaps along both axes.
fn distance(a: &Region, b: &Region) -> i64 {
    let gap = |axis: usize| {
        let [a_start, b_start] = [a, b].map(|region| i64::from(region.origin[axis]));
        let [a_size, b_size] = [a, b].map(|region| i64::from(region.size[axis]));
        (b_start - a_start - a_size).max(a_start - b_start - b_size)
    };
    gap(0).max(gap(1))
}

fn assert_valid_layout(plan: &AtlasPlan, settings: &BakeSettings, budget: u64) {
    assert!(plan.map_sizes.len() <= 8);
    let mut used = vec![[0, 0]; plan.map_sizes.len()];
    for (index, region) in plan.regions.iter().enumerate() {
        let map = &mut used[region.lightmap];
        *map = [0, 1].map(|axis| map[axis].max(region.origin[axis] + region.size[axis]));
        for other in &plan.regions[..index] {
            if other.lightmap == region.lightmap {
                // Each of the two fills its own padding.
                assert!(distance(region, other) >= 2 * i64::from(settings.padding));
            }
        }
    }
    assert_eq!(plan.map_sizes, used, "maps are trimmed to their regions");
    assert!(used.iter().flatten().all(|edge| *edge <= settings.max_edge));
    let texels: u64 = used.iter().map(|[w, h]| u64::from(w * h)).sum();
    assert!(texels <= budget);
}

#[test]
fn a_thousand_random_sets_keep_their_distance_and_report_what_fits() {
    let mut random = Random(2026);
    let (mut fitted, mut full) = (0, 0);
    for set in 0..1000 {
        let count = random.within(1, 40);
        let meshes = (0..count)
            .map(|_| sheet(random.within(1, 40) as f32, random.within(1, 40) as f32))
            .collect();
        let scene = input(meshes);
        let settings = BakeSettings {
            texels_per_metre: random.within(1, 24) as f32 * 0.25,
            max_edge: random.within(64, 256),
            padding: random.within(1, 4),
            ..BakeSettings::default()
        };
        let budget = u64::from(random.within(10_000, 200_000));
        let first = plan(&scene, &settings, budget);
        assert_eq!(first, plan(&scene, &settings, budget), "set {set}");
        match first {
            Ok(plan) => {
                fitted += 1;
                assert_eq!(plan.regions.len(), scene.instances.len());
                assert_valid_layout(&plan, &settings, budget);
            }
            Err(error) => {
                full += 1;
                let density = fitting_density(Err(error)).unwrap();
                let at = |texels_per_metre: f32| BakeSettings {
                    texels_per_metre,
                    ..settings.clone()
                };
                let fitting = plan(&scene, &at(density), budget).unwrap();
                assert_valid_layout(&fitting, &settings, budget);
                fitting_density(plan(&scene, &at(density * 1.01), budget));
            }
        }
    }
    assert!(
        fitted > 100 && full > 100,
        "{fitted} fitted, {full} did not"
    );
}

#[test]
fn the_reported_density_is_the_largest_that_fits() {
    let scene = input(vec![sheet(1.0, 1.0)]);
    // One region of at most 64 texels per edge.
    let mut small = settings(100.0);
    small.max_edge = 64;
    let density = fitting_density(plan(&scene, &small, NO_BUDGET_LIMIT)).unwrap();
    assert!((63.9..=64.0).contains(&density), "{density}");
    // 8 x 8 texels fit in a budget of 64, but not of 63, which holds 7 x 7.
    plan(&scene, &settings(8.0), 64).unwrap();
    let density = fitting_density(plan(&scene, &settings(8.0), 63)).unwrap();
    assert!((6.99..=7.0).contains(&density), "{density}");
    // The smallest region has 16 texels.
    assert_eq!(fitting_density(plan(&scene, &settings(8.0), 15)), None);
}

// Checks of the second UV set

#[test]
fn missing_uv2_lists_every_receiver() {
    let mut scene = input(vec![sheet(8.0, 8.0); 3]);
    scene.meshes[0].uv2.clear();
    scene.meshes[2].uv2.clear();
    assert_eq!(
        plan(&scene, &settings(1.0), NO_BUDGET_LIMIT),
        Err(LightmapError::MissingUv2 {
            entities: vec!["e0000".to_owned(), "e0002".to_owned()],
        })
    );
}

#[test]
fn uv2_outside_the_unit_square_is_rejected() {
    for value in [1.0_f32.next_up(), 0.0_f32.next_down(), -1.0, 1.0e30] {
        for axis in [0, 1] {
            let mut scene = input(vec![sheet(8.0, 8.0); 2]);
            scene.meshes[1].uv2[2][axis] = value;
            assert_eq!(
                uv2_problem(plan(&scene, &settings(1.0), NO_BUDGET_LIMIT)),
                ("e0001".to_owned(), Uv2Problem::OutOfRange),
                "{value}"
            );
        }
    }
    let mut negative_zero = sheet(8.0, 8.0);
    negative_zero.uv2[0] = [-0.0, -0.0];
    plan_one(negative_zero).unwrap();
}

#[test]
fn inconsistent_meshes_are_rejected_with_the_entity() {
    let changes: [fn(&mut BakeInput); 15] = [
        |scene| scene.meshes[1].uv2[3][0] = f32::NAN,
        |scene| scene.meshes[1].uv2[3][1] = f32::INFINITY,
        |scene| scene.meshes[1].uv2[3][1] = f32::NEG_INFINITY,
        |scene| scene.meshes[1].positions[0][2] = f32::NAN,
        |scene| scene.meshes[1].normals = vec![[0.0, f32::INFINITY, 0.0]; 4],
        |scene| scene.meshes[1].normals = vec![[0.0, 1.0, 0.0]; 3],
        |scene| scene.meshes[1].uv2.truncate(3),
        |scene| scene.meshes[1].indices.truncate(5),
        |scene| scene.meshes[1].indices[4] = 4,
        |scene| scene.meshes[1].indices[4] = u32::MAX,
        |scene| scene.instances[1].mesh = 2,
        |scene| scene.instances[1].world_from_local[3][0] = f32::NAN,
        // Each value is finite, but the product is not in `f32`.
        |scene| scene.instances[1].world_from_local[0][0] = f32::MAX,
        |scene| scene.instances[1].receiver.as_mut().unwrap().density = 0.0,
        |scene| scene.instances[1].receiver.as_mut().unwrap().density = f32::NAN,
    ];
    for (index, change) in changes.into_iter().enumerate() {
        let mut scene = input(vec![sheet(8.0, 8.0); 2]);
        change(&mut scene);
        match plan(&scene, &settings(1.0), NO_BUDGET_LIMIT) {
            Err(LightmapError::Input { entity, message }) => {
                assert_eq!(entity, "e0001", "change {index}");
                assert!(!message.is_empty());
            }
            other => panic!("change {index}: expected an input error, got {other:?}"),
        }
    }
}

#[test]
fn a_chart_without_area_is_rejected() {
    // The first chart is fine. The second is a line, then a point, then a line that is
    // straight only up to the rounding of `f32`.
    let line = [0.75, 0.0, 0.75, 1.0];
    let point = [0.75, 0.75, 0.75, 0.75];
    for flat in [line, point] {
        let mesh = sheets(&[([4.0, 8.0], [0.0, 0.0, 0.5, 1.0]), ([4.0, 8.0], flat)]);
        assert_eq!(
            uv2_problem(plan_one(mesh)),
            ("e0000".to_owned(), Uv2Problem::Degenerate)
        );
    }
    let rounded = mesh(
        vec![[0.0, 0.0, 0.0], [8.0, 0.0, 0.0], [0.0, 0.0, 8.0]],
        vec![[0.1, 0.3], [0.2, 0.6], [0.3, 0.9]],
        vec![0, 1, 2],
    );
    assert_eq!(
        uv2_problem(plan_one(rounded)),
        ("e0000".to_owned(), Uv2Problem::Degenerate)
    );
}

#[test]
fn triangles_without_area_in_space_are_dropped() {
    let mut scene = input(vec![sheet(8.0, 8.0)]);
    let clean = plan(&scene, &settings(1.0), NO_BUDGET_LIMIT).unwrap();
    // A triangle with a doubled vertex, and one along an edge; the UV2 of both is flat too.
    scene.meshes[0].indices.extend([0, 0, 1, 1, 2, 1]);
    assert_eq!(
        plan(&scene, &settings(1.0), NO_BUDGET_LIMIT).unwrap(),
        clean
    );
    // Nothing is left: the smallest region, without a covered texel.
    scene.meshes[0].indices = vec![0, 0, 1];
    let empty = plan(&scene, &settings(1.0), NO_BUDGET_LIMIT).unwrap();
    assert_eq!(empty.regions[0].size, [4, 4]);
    assert_eq!(texels(&scene, &empty.regions[0]), []);
}

#[test]
fn overlapping_charts_are_rejected_with_their_texels() {
    // 8 x 8 texels: both charts hold the columns 2 and 3.
    let mesh = sheets(&[
        ([4.0, 8.0], [0.0, 0.0, 0.5, 1.0]),
        ([4.0, 8.0], [0.25, 0.0, 0.75, 1.0]),
    ]);
    assert_eq!(
        uv2_problem(plan_one(mesh)),
        ("e0000".to_owned(), Uv2Problem::Overlap { texels: 16 })
    );
    // One chart inside another, mirrored: 2 x 2 texels.
    let mesh = sheets(&[
        ([8.0, 7.5], [0.0, 0.0, 1.0, 1.0]),
        ([2.0, 4.0], [0.75, 0.25, 0.5, 0.5]),
    ]);
    // sqrt((60 + 8) / (1 + 1 / 16)) = 8
    assert_eq!(
        uv2_problem(plan_one(mesh)),
        ("e0000".to_owned(), Uv2Problem::Overlap { texels: 4 })
    );
    // Many layers do not make the count wrong, and end the search early.
    let layers = [([8.0, 8.0], [0.0, 0.0, 1.0, 1.0]); 50];
    assert_eq!(
        uv2_problem(plan_one(sheets(&layers))),
        ("e0000".to_owned(), Uv2Problem::Overlap { texels: 64 })
    );
}

#[test]
fn shared_edges_and_vertices_on_texel_centres_are_no_overlap() {
    // The diagonal of the sheet runs through the centres of 8 texels.
    plan_one(sheet(8.0, 8.0)).unwrap();
    // Without common vertices, for example because every face has its own normals.
    let mut split = sheet(8.0, 8.0);
    let corners: Vec<usize> = split.indices.iter().map(|&index| index as usize).collect();
    split = mesh(
        corners
            .iter()
            .map(|&corner| split.positions[corner])
            .collect(),
        corners.iter().map(|&corner| split.uv2[corner]).collect(),
        (0..6).collect(),
    );
    assert_eq!(plan_one(split).unwrap().warnings, []);
    // Four triangles around a vertex on the centre of the texel (4, 4): 4.5 / 8 = 0.5625.
    let fan = mesh(
        vec![
            [0.0, 0.0, 0.0],
            [8.0, 0.0, 0.0],
            [8.0, 0.0, 8.0],
            [0.0, 0.0, 8.0],
            [4.5, 0.0, 4.5],
        ],
        vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            [0.5625, 0.5625],
        ],
        vec![0, 1, 4, 1, 2, 4, 2, 3, 4, 3, 0, 4],
    );
    assert_eq!(plan_one(fan).unwrap().warnings, []);
}

#[test]
fn two_triangles_with_a_common_edge_may_share_texels() {
    // The back of a two-sided triangle uses the vertices of its front.
    let positions = vec![[0.0, 0.0, 0.0], [8.0, 0.0, 0.0], [0.0, 0.0, 8.0]];
    let uv2 = vec![[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let two_sided = mesh(positions.clone(), uv2.clone(), vec![0, 1, 2, 2, 1, 0]);
    plan_one(two_sided).unwrap();
    // With vertices of its own, it is another part of the mesh. On 8 texels per edge, each owns
    // 7 + 6 + ... + 1 = 28 centres. The 8 centres on the long side belong to what lies right of
    // it, which is outside.
    let copied = mesh(
        [positions.clone(), positions].concat(),
        [uv2.clone(), uv2].concat(),
        vec![0, 1, 2, 5, 4, 3],
    );
    assert_eq!(
        uv2_problem(plan_one(copied)),
        ("e0000".to_owned(), Uv2Problem::Overlap { texels: 28 })
    );
}

#[test]
fn charts_closer_than_two_texels_give_a_warning() {
    let warning = |texels: f32| {
        vec![BakeWarning::ChartGap {
            entity: "e0000".to_owned(),
            texels,
        }]
    };
    // Rims at 3.5 and 4.5 of 8 texels.
    let columns = sheets(&[
        ([3.5, 8.0], [0.0, 0.0, 0.4375, 1.0]),
        ([3.5, 8.0], [0.5625, 0.0, 1.0, 1.0]),
    ]);
    let scene = input(vec![columns]);
    let warnings = |density| {
        plan(&scene, &settings(density), NO_BUDGET_LIMIT)
            .unwrap()
            .warnings
    };
    assert_eq!(warnings(1.0), warning(1.0));
    // The same gap is 2 texels wide in a region of 16.
    assert_eq!(warnings(2.0), []);
    // Corner to corner: (3, 3) to (4, 4).
    let diagonal = sheets(&[
        ([3.0, 3.0], [0.0, 0.0, 0.375, 0.375]),
        ([4.0, 4.0], [0.5, 0.5, 1.0, 1.0]),
    ]);
    assert_eq!(
        plan_one(diagonal).unwrap().warnings,
        warning(std::f32::consts::SQRT_2)
    );
    // Charts that touch in the UV plane, but not in space.
    let touching = sheets(&[
        ([4.0, 8.0], [0.0, 0.0, 0.5, 1.0]),
        ([4.0, 8.0], [0.5, 0.0, 1.0, 1.0]),
    ]);
    assert_eq!(plan_one(touching).unwrap().warnings, warning(0.0));
}

// Limits

#[test]
fn counts_and_settings_are_limited() {
    let limit = |result: Result<AtlasPlan, LightmapError>| match result {
        Err(LightmapError::Limit { value, max, .. }) => (value, max),
        other => panic!("expected a limit, got {other:?}"),
    };
    let mut scene = input(vec![sheet(1.0, 1.0)]);
    scene.instances = vec![instance("same", 0); 4097];
    let result = plan(&scene, &settings(1.0), NO_BUDGET_LIMIT);
    assert_eq!(limit(result), (4097, 4096));
    // Instances that only occlude count as well.
    scene.meshes[0].indices = [0, 1, 2].repeat(4000);
    scene.instances.truncate(1001);
    for instance in &mut scene.instances {
        instance.receiver = None;
    }
    let result = plan(&scene, &settings(1.0), NO_BUDGET_LIMIT);
    assert_eq!(limit(result), (4_004_000, 4_000_000));
    scene.instances.truncate(1000);
    plan(&scene, &settings(1.0), NO_BUDGET_LIMIT).unwrap();

    assert!(matches!(
        plan(&scene, &settings(0.0), NO_BUDGET_LIMIT),
        Err(LightmapError::Setting { .. })
    ));
}

// Texels

#[test]
fn a_texel_stands_for_the_surface_at_its_centre() {
    // 4 m along u and 16 m along v on 8 x 8 texels: half a metre per column, 2 m per row, and
    // the first row at v = 0.
    let found = planned_texels(&input(vec![sheet(4.0, 16.0)]));
    assert_eq!(found.len(), 64);
    for (index, texel) in found.iter().enumerate() {
        let [column, row] = [index as u32 % 8, index as u32 / 8];
        assert_eq!(texel.at, [column, row]);
        let expected = Vec3::new(column as f32 * 0.5 + 0.25, 0.0, row as f32 * 2.0 + 1.0);
        assert_eq!(texel.position, expected);
        // The diagonal belongs to both triangles, and the lower index counts.
        assert_eq!(texel.triangle, u32::from(row > column));
    }
}

#[test]
fn the_renderer_reads_a_texel_where_it_was_taken() {
    let scene = input(vec![sheet(4.0, 4.0), sheet(8.0, 8.0)]);
    let plan = plan(&scene, &settings(1.0), NO_BUDGET_LIMIT).unwrap();
    for region in &plan.regions {
        let map_size = plan.map_sizes[region.lightmap];
        let (scale, offset) = region.binding(map_size);
        for texel in texels(&scene, region) {
            // These sheets have one metre per texel, so the UV2 follows from the position.
            let uv2 = [
                texel.position.x / region.size[0] as f32,
                texel.position.z / region.size[1] as f32,
            ];
            for axis in [0, 1] {
                // As in `engine_lightmap_uv`; the centre of a texel is half a texel in.
                let sampled = (uv2[axis] * scale[axis] + offset[axis]) * map_size[axis] as f32;
                let centre = (region.origin[axis] + texel.at[axis]) as f32 + 0.5;
                assert_eq!(sampled, centre);
            }
        }
    }
}

#[test]
fn a_triangle_smaller_than_a_texel_covers_it() {
    // On 4 x 4 texels the corners lie at (1.25, 1.25), (1.5, 1.25) and (1.25, 1.5), all in the
    // texel (1, 1). Its centre (1.5, 1.5) is outside. The nearest point is the middle of the
    // long side.
    let edge = 1.0 / 64.0;
    let small = mesh(
        vec![[0.0, 0.0, 0.0], [edge, 0.0, 0.0], [0.0, 0.0, edge]],
        vec![[0.3125, 0.3125], [0.375, 0.3125], [0.3125, 0.375]],
        vec![0, 1, 2],
    );
    let found = planned_texels(&input(vec![small]));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].at, [1, 1]);
    assert_eq!(found[0].position, Vec3::new(edge / 2.0, 0.0, edge / 2.0));
}

#[test]
fn texels_at_the_rim_stand_for_the_nearest_surface() {
    // Up to 3.25 of 8 texels: column 3 is covered by a quarter, its centre is outside.
    let left = sheets(&[([3.25, 8.0], [0.0, 0.0, 0.40625, 1.0])]);
    // From 4.75 to the right border of the UV plane: column 4 is covered by a quarter.
    let right = sheets(&[([3.25, 8.0], [0.59375, 0.0, 1.0, 1.0])]);
    let x_left = [0.5, 1.5, 2.5, 3.25];
    let x_right = [0.0, 0.75, 1.75, 2.75];
    for (mesh, first, x) in [(left, 0, x_left), (right, 4, x_right)] {
        let found = planned_texels(&input(vec![mesh]));
        assert_eq!(found.len(), 32);
        for (index, texel) in found.iter().enumerate() {
            let [column, row] = [index % 4, index / 4];
            assert_eq!(texel.at, [first + column as u32, row as u32]);
            assert_eq!(texel.position, Vec3::new(x[column], 0.0, row as f32 + 0.5));
        }
    }
}

#[test]
fn normals_follow_the_authored_side() {
    // The winding normal of a sheet points down.
    let mut scene = input(vec![sheet(8.0, 8.0)]);
    let normals = |scene: &BakeInput| {
        let found = planned_texels(scene);
        assert_eq!(found.len(), 64);
        (found[0].normal, found[0].face_normal)
    };
    assert_eq!(normals(&scene), (Vec3::NEG_Y, Vec3::NEG_Y));
    // A mirrored instance keeps its side, as authored normals do.
    scene.instances[0].world_from_local[0][0] = -1.0;
    assert_eq!(normals(&scene), (Vec3::NEG_Y, Vec3::NEG_Y));
    scene.meshes[0].normals = vec![[0.0, 3.0, 0.0]; 4];
    assert_eq!(normals(&scene), (Vec3::Y, Vec3::Y));
    scene.instances[0].world_from_local[0][0] = 1.0;
    assert_eq!(normals(&scene), (Vec3::Y, Vec3::Y));
    // Zero means the face normal.
    scene.meshes[0].normals = vec![[0.0, 0.0, 0.0]; 4];
    assert_eq!(normals(&scene), (Vec3::NEG_Y, Vec3::NEG_Y));
}

#[test]
fn normals_are_interpolated_and_transformed_like_in_the_renderer() {
    // Halfway along u, the sum of (1, 1, 0) and (-1, 1, 0) points up.
    let mut scene = input(vec![sheet(8.0, 8.0)]);
    let (left, right) = ([1.0, 1.0, 0.0], [-1.0, 1.0, 0.0]);
    scene.meshes[0].normals = vec![left, right, right, left];
    // At the centre of column 0, 1/16 of the way: (1 - 2/16, 1, 0).
    let first = planned_texels(&scene)[0].normal;
    let expected = Vec3::new(0.875, 1.0, 0.0).normalize();
    assert!((first - expected).length() < 1e-6, "{first}");
    // Stretched by 4 along x, the slope of the surface is a quarter: (0.875 / 4, 1, 0). The
    // region has sqrt(256) = 16 texels, so its column 0 is 1/32 along: (0.9375 / 4, 1, 0).
    scene.instances[0].world_from_local[0][0] = 4.0;
    let first = planned_texels(&scene)[0];
    let expected = Vec3::new(0.9375 / 4.0, 1.0, 0.0).normalize();
    assert!((first.normal - expected).length() < 1e-6, "{first:?}");
    assert_eq!(first.face_normal, Vec3::Y);
}

#[test]
fn regions_that_no_plan_returns_have_no_texels() {
    let scene = input(vec![sheet(8.0, 8.0)]);
    let region = |instance, size| Region {
        instance,
        lightmap: 0,
        origin: [0, 0],
        size,
    };
    assert_eq!(texels(&scene, &region(0, [8, 8])).len(), 64);
    for bad in [
        region(1, [8, 8]),
        region(0, [0, 8]),
        region(0, [8, 2049]),
        region(0, [u32::MAX, u32::MAX]),
    ] {
        assert_eq!(texels(&scene, &bad), []);
    }
    let mut broken = scene.clone();
    broken.meshes[0].uv2.clear();
    broken.meshes[0].indices.push(9);
    assert_eq!(texels(&broken, &region(0, [8, 8])), []);
}

// Dilation

/// A map of grey texels.
fn grey(size: [u32; 2], values: &[f32]) -> LightmapImage {
    LightmapImage {
        size,
        pixels: values.iter().map(|&value| [value; 3]).collect(),
    }
}

fn region_at(origin: [u32; 2], size: [u32; 2]) -> Region {
    Region {
        instance: 0,
        lightmap: 0,
        origin,
        size,
    }
}

#[test]
fn dilation_fills_invalid_texels_and_the_padding() {
    // The region is the middle row without its two outer columns on each side. Its middle texel
    // is invalid, and the 9s are old content.
    #[rustfmt::skip]
    let mut map = grey([7, 3], &[
        9.0, 9.0, 9.0, 9.0, 9.0, 9.0, 9.0,
        9.0, 9.0, 1.0, 9.0, 3.0, 9.0, 9.0,
        9.0, 9.0, 9.0, 9.0, 9.0, 9.0, 9.0,
    ]);
    dilate(
        &mut map,
        &region_at([2, 1], [3, 1]),
        &[true, false, true],
        1,
    );
    // One texel of padding, so the first and the last column stay.
    #[rustfmt::skip]
    let expected = grey([7, 3], &[
        9.0, 1.0, 1.0, 2.0, 3.0, 3.0, 9.0,
        9.0, 1.0, 1.0, 2.0, 3.0, 3.0, 9.0,
        9.0, 1.0, 1.0, 2.0, 3.0, 3.0, 9.0,
    ]);
    assert_eq!(map, expected);
}

#[test]
fn dilation_proceeds_in_rings() {
    // The middle texel is two away from both valid ones. Padding ends at the border of the map.
    let mut map = grey([5, 1], &[1.0, 0.0, 0.0, 0.0, 9.0]);
    let valid = [true, false, false, false, true];
    dilate(&mut map, &region_at([0, 0], [5, 1]), &valid, 16);
    assert_eq!(map, grey([5, 1], &[1.0, 1.0, 5.0, 9.0, 9.0]));
    // Channels are filled separately, and a mean of equal values is exact.
    let colour = [0.1, 0.2, 0.7];
    let mut map = LightmapImage {
        size: [6, 6],
        pixels: vec![[0.0; 3]; 36],
    };
    map.pixels[14] = colour;
    let mut valid = [false; 4];
    valid[0] = true;
    dilate(&mut map, &region_at([2, 2], [2, 2]), &valid, 2);
    assert_eq!(map.pixels, [colour; 36]);
}

#[test]
fn dilation_leaves_a_region_without_a_valid_texel_unchanged() {
    let before = grey([3, 2], &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let mut map = before.clone();
    dilate(&mut map, &region_at([1, 0], [2, 2]), &[false; 4], 2);
    assert_eq!(map, before);
}

#[test]
fn dilation_ignores_arguments_that_do_not_match() {
    let before = grey([3, 2], &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
    let valid = [true, false, false, false];
    let fits = region_at([1, 0], [2, 2]);
    let cases = [
        (region_at([2, 0], [2, 2]), &valid[..]),
        (region_at([1, 1], [2, 2]), &valid[..]),
        (region_at([u32::MAX, 0], [2, 2]), &valid[..]),
        (fits, &valid[..3]),
        (region_at([0, 0], [0, 0]), &valid[..0]),
    ];
    for (region, valid) in cases {
        let mut map = before.clone();
        dilate(&mut map, &region, valid, u32::MAX);
        assert_eq!(map, before, "{region:?}");
    }
    let mut short = before.clone();
    short.pixels.pop();
    let unchanged = short.clone();
    dilate(&mut short, &fits, &valid, 1);
    assert_eq!(short, unchanged);
}
