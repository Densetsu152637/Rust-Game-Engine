use super::*;
use engine_pcg::{FlatSurface, FnSurface};

fn bounds(side: f32) -> Aabb {
    Aabb::new([0.0, 0.0, 0.0], [side, 100.0, side])
}

#[test]
fn candidate_cells_are_powers_of_two_with_about_two_candidates() {
    for (density, cell) in [
        (1.0, 1.0),
        (0.125, 4.0),
        (8.0, 0.5),
        (0.0001, 32.0),
        (64.0, 0.25),
    ] {
        let c = candidate_cell(density);
        assert_eq!(c, cell, "density {density}");
    }
}

#[test]
fn empty_types_and_empty_bounds_give_empty_fields() {
    let surface = FlatSurface::new(0.0);
    let r = scatter(&[], &surface, &ScatterParams::new(1, bounds(10.0))).unwrap();
    assert!(r.field.is_empty());
    let t = [FoliageType::new("a", "m")];
    let r = scatter(
        &t,
        &surface,
        &ScatterParams::new(1, Aabb::new([0.0; 3], [0.0, 1.0, 0.0])),
    )
    .unwrap();
    assert!(r.field.is_empty());
}

#[test]
fn texture_density_maps_must_be_resolved_and_unknown_layers_fail() {
    let surface = FlatSurface::new(0.0);
    let mut t = FoliageType::new("a", "m");
    t.density_map = DensityMap::Texture {
        asset: "d".into(),
        origin: [0.0; 2],
        size: [1.0; 2],
    };
    let e = scatter(&[t.clone()], &surface, &ScatterParams::new(1, bounds(10.0))).unwrap_err();
    assert_eq!(e.code, "foliage.density.unresolved");
    t.density_map = DensityMap::Layer {
        layer: "nope".into(),
        invert: false,
        threshold: 0.0,
    };
    let e = scatter(&[t], &surface, &ScatterParams::new(1, bounds(10.0))).unwrap_err();
    assert_eq!(e.code, "foliage.density.layer");
}

#[test]
fn instance_cap_is_an_error_not_a_truncation() {
    let surface = FlatSurface::new(0.0);
    let mut t = FoliageType::new("a", "m");
    t.density = 4.0;
    let mut p = ScatterParams::new(1, bounds(20.0));
    p.max_instances = 100;
    assert_eq!(
        scatter(&[t], &surface, &p).unwrap_err().code,
        "foliage.limit.instances"
    );
}

#[test]
fn layer_density_follows_the_painted_weight() {
    // Weight 1 on the left half and 0 on the right half.
    let surface = FnSurface::new(Aabb::new([0.0; 3], [40.0, 10.0, 40.0]), |_, _| 0.0)
        .with_layer("grass", |x, _| if x < 20.0 { 1.0 } else { 0.0 });
    let mut t = FoliageType::new("g", "m");
    t.density = 1.0;
    t.density_map = DensityMap::Layer {
        layer: "grass".into(),
        invert: false,
        threshold: 0.0,
    };
    let r = scatter(&[t], &surface, &ScatterParams::new(3, bounds(40.0))).unwrap();
    assert!(r.field.len() > 600);
    assert!(r.field.iter().all(|i| i.position[0] < 20.0));
}

#[test]
fn a_huge_candidate_count_fails_fast_before_anything_is_drawn() {
    // 500 x 500 m at density 64 would draw 16 million candidates (> 500 MB).
    let surface = FlatSurface::new(0.0);
    let mut t = FoliageType::new("dense", "m");
    t.density = 64.0;
    let mut p = ScatterParams::new(1, Aabb::new([0.0; 3], [500.0, 100.0, 500.0]));
    p.max_instances = 65_536;
    let started = std::time::Instant::now();
    let e = scatter(&[t], &surface, &p).unwrap_err();
    assert_eq!(e.code, "foliage.limit.candidates", "{e:?}");
    assert!(e.message.contains("candidates"), "{}", e.message);
    assert!(
        started.elapsed() < std::time::Duration::from_millis(250),
        "the limit is checked before drawing: {:?}",
        started.elapsed()
    );
    let mut out = Vec::new();
    let query = CandidateQuery {
        seed: 1,
        type_index: 0,
        density: 64.0,
        rect: [[0.0, 0.0], [500.0, 500.0]],
        origin: [0.0; 2],
        max_candidates: 1_000_000,
    };
    let e = candidates(&query, &mut out).unwrap_err();
    assert_eq!(e.code, "foliage.limit.candidates");
    assert!(out.is_empty());
}

#[test]
fn the_same_absolute_forest_is_produced_at_any_origin_offset() {
    // The ground is 0.5 * absolute x; the local frame is shifted by 2048 m in x and -300 m in z.
    let near = FnSurface::new(Aabb::new([0.0; 3], [60.0, 1000.0, 60.0]), |x, _| 0.5 * x);
    let far = FnSurface::new(
        Aabb::new([-2048.0, 0.0, 300.0], [-1988.0, 1000.0, 360.0]),
        |x, _| 0.5 * (x + 2048.0),
    );
    let mut t = FoliageType::new("a", "m");
    t.density = 0.5;
    t.min_spacing = 0.7;
    let mut p = ScatterParams::new(9, Aabb::new([0.0; 3], [60.0, 1000.0, 60.0]));
    let a = scatter(&[t.clone()], &near, &p).unwrap().field;
    p.bounds = Aabb::new([-2048.0, 0.0, 300.0], [-1988.0, 1000.0, 360.0]);
    p.origin = [2048.0, -300.0];
    let b = scatter(&[t], &far, &p).unwrap().field;
    assert!(a.len() > 800, "{}", a.len());
    assert_eq!(a.len(), b.len());
    let absolute = |f: &FoliageField, ox: f64, oz: f64| -> Vec<[f64; 3]> {
        f.iter()
            .map(|i| {
                [
                    f64::from(i.position[0]) + ox,
                    f64::from(i.position[1]),
                    f64::from(i.position[2]) + oz,
                ]
            })
            .collect()
    };
    let (pa, pb) = (absolute(&a, 0.0, 0.0), absolute(&b, 2048.0, -300.0));
    // Every instance of one forest has a partner in the other within 1 mm.
    for p in &pa {
        let nearest = pb
            .iter()
            .map(|q| (0..3).map(|k| (p[k] - q[k]).abs()).fold(0.0, f64::max))
            .fold(f64::INFINITY, f64::min);
        assert!(nearest < 1e-3, "{p:?}: nearest {nearest}");
    }
}
