//! Measures a split edge in the finished map using a known RGB gradient.
mod common;

use common::{add, baked, empty, matte, receive, region, settings};
use engine_lightmap::denoise::TracedRegion;
use engine_lightmap::seams::fit_seams;
use engine_lightmap::texels::texels;
use engine_lightmap::{BakeInput, BakeMesh, BakeSide, LightmapImage, Region, Sky};

// The shared edge runs in opposite directions in the index list. It maps
// to columns 3 and 12 in the region, with eight empty columns between.
fn scene() -> (BakeInput, TracedRegion, LightmapImage) {
    let mut input = empty(Sky::None);
    let a = [0.0, 0.0, 0.0];
    let b = [0.0, 1.0, 0.0];
    let mesh = BakeMesh {
        positions: vec![a, b, [-1.0, 0.0, 0.0], b, a, [1.0, 1.0, 0.0]],
        normals: vec![[0.0, 0.0, 1.0]; 6],
        uv: vec![[0.0; 2]; 6],
        uv2: vec![
            [0.25, 0.0],
            [0.25, 1.0],
            [0.0, 0.0],
            [0.75, 1.0],
            [0.75, 0.0],
            [1.0, 1.0],
        ],
        colors: vec![[1.0; 3]; 6],
        indices: (0..6).collect(),
    };
    let region = Region {
        instance: add(&mut input, "cut", mesh, matte([1.0; 3])),
        lightmap: 0,
        origin: [2, 1],
        size: [16, 8],
    };
    let texels = texels(&input, &region);
    let traced = TracedRegion {
        region,
        valid: vec![true; texels.len()],
        halves: [Vec::new(), Vec::new()],
        texels,
    };
    let mut map = LightmapImage {
        size: [20, 10],
        pixels: vec![[0.25; 3]; 200],
    };
    for row in 1..=8 {
        map.pixels[row * 20 + 5] = [row as f32, 0.0, 1.0];
        map.pixels[row * 20 + 14] = [0.0, 4.0, 1.0];
    }
    (input, traced, map)
}

fn mean_gap(map: &LightmapImage) -> f32 {
    let mut total = 0.0;
    for row in 1..=8 {
        let left = map.pixels[row * 20 + 5];
        let right = map.pixels[row * 20 + 14];
        for (a, b) in left.into_iter().zip(right) {
            total += (a - b).abs();
        }
    }
    total / 24.0
}

#[test]
fn fit_reduces_the_gap_by_at_least_eighty_percent() {
    let (input, traced, original) = scene();
    let mut maps = [original.clone()];
    fit_seams(&input, &[traced], &mut maps).unwrap();
    let fitted = &maps[0];
    assert!(mean_gap(&original) > 0.0);
    assert!(mean_gap(fitted) <= 0.2 * mean_gap(&original));
    for (i, pixel) in fitted.pixels.iter().enumerate() {
        assert!(pixel.iter().all(|v| v.is_finite() && *v >= 0.0));
        if !matches!(i % 20, 5 | 14) || !(1..=8).contains(&(i / 20)) {
            assert_eq!(*pixel, original.pixels[i]);
        }
    }
    for row in 1..=8 {
        let left = fitted.pixels[row * 20 + 5];
        let right = fitted.pixels[row * 20 + 14];
        assert!((left[0] + right[0] - row as f32).abs() < 1e-5);
        assert!((left[1] + right[1] - 4.0).abs() < 1e-5);
    }
}

#[test]
fn hard_normal_at_one_endpoint_keeps_both_charts_unchanged() {
    let (mut input, traced, original) = scene();
    input.meshes[0].normals[3] = [0.0, 1.0, 0.0];
    let mut maps = [original.clone()];
    fit_seams(&input, &[traced], &mut maps).unwrap();
    assert_eq!(maps[0], original);
}

#[test]
fn flat_shading_uses_face_normals_and_skips_invalid_samples() {
    let (mut input, mut traced, original) = scene();
    input.meshes[0].normals.clear();
    for (texel, valid) in traced.texels.iter().zip(&mut traced.valid) {
        *valid = texel.triangle == 0 || texel.at[1] >= 4;
    }
    let mut maps = [original.clone()];
    fit_seams(&input, &[traced], &mut maps).unwrap();
    assert_eq!(maps[0].pixels[25], original.pixels[25]);
    assert!(mean_gap(&maps[0]) < mean_gap(&original));
}

#[test]
fn inconsistent_map_is_rejected_before_writing() {
    let (input, traced, mut map) = scene();
    map.pixels.pop();
    assert!(fit_seams(&input, &[traced], &mut [map]).is_err());
}

#[test]
fn scale_exposes_a_hard_edge_in_world_space() {
    let (mut input, mut traced, original) = scene();
    input.meshes[0].normals[3] = [0.001, 0.0, 1.0];
    input.instances[0].world_from_local[0][0] = 0.001;
    traced.texels = texels(&input, &traced.region);
    let mut maps = [original.clone()];
    fit_seams(&input, &[traced], &mut maps).unwrap();
    assert_eq!(maps[0], original);
}

#[test]
fn bake_fits_the_split_before_padding() {
    let (mut input, _, _) = scene();
    input.sky = Sky::Cube {
        edge: 1,
        faces: [0.0, 1.0, 2.0, 3.0, 4.0, 5.0].map(|v| vec![[v; 3]]),
        rotation: [0.0, 0.0, 0.0, 1.0],
        intensity: 1.0,
    };
    // The two triangles span one square metre over a quarter of the UV plane.
    receive(&mut input, 0, 16, 4.0, BakeSide::Front);
    let mut options = settings(8, 1);
    let (width, before) = region(&baked(&input, &options), 0);
    assert_eq!(width, 16);
    options.seams = true;
    let (_, after) = region(&baked(&input, &options), 0);
    let gap = |pixels: &[[f64; 3]]| {
        pixels
            .chunks_exact(width)
            .map(|row| (row[3][0] - row[12][0]).abs())
            .sum::<f64>()
    };
    assert!(gap(&before) > 0.0);
    assert!(gap(&after) <= 0.2 * gap(&before));
}
