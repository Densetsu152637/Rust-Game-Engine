//! The maps as the renderer reads them.
mod common;

use common::{Quad, add, baked, empty, form_factor, matte, receive, settings, unlit};
use engine_lightmap::{BakeOutput, BakeSide, Sky};

/// Height of the panels over the floors.
const HEIGHT: f64 = 1.25;

/// The value of a coordinate after `pack2x16unorm` and `unpack2x16unorm`, as an instance stores
/// the scale and offset (`engine-render-pipeline/src/wgsl/mesh.wgsl`).
fn stored(value: f32) -> f64 {
    (f64::from(value) * 65_535.0).round() / 65_535.0
}

/// Reads the light at a second UV coordinate: `uv2 * scale + offset`, then bilinear between texel
/// centres and clamped to the edge, with the top row first (`textureSampleLevel` in
/// `engine-render-pipeline/src/indirect/material.wgsl:69`).
fn sample(output: &BakeOutput, instance: usize, uv2: [f64; 2]) -> f64 {
    let region = output
        .regions
        .iter()
        .find(|region| region.instance == instance)
        .unwrap();
    let map = &output.maps[region.lightmap];
    let (scale, offset) = region.binding(map.size);
    let at = [0, 1].map(|axis| {
        let uv = uv2[axis] * stored(scale[axis]) + stored(offset[axis]);
        uv * f64::from(map.size[axis]) - 0.5
    });
    let texel = |column: f64, row: f64| {
        let [column, row] = [(column, 0), (row, 1)]
            .map(|(index, axis)| index.clamp(0.0, f64::from(map.size[axis]) - 1.0) as usize);
        f64::from(map.pixels[row * map.size[0] as usize + column][0])
    };
    let [left, top] = at.map(f64::floor);
    let [x, y] = [at[0] - left, at[1] - top];
    let row = |row: f64| texel(left, row) * (1.0 - x) + texel(left + 1.0, row) * x;
    row(top) * (1.0 - y) + row(top + 1.0) * y
}

/// A floor of 3 m x 2 m with u along x and v along z, baked twice, and an unlit panel over the
/// corner u = 0, v = 1 of the first one. The second one lies 10 m along x and is turned by 180
/// degrees about y, with a panel over its corner u = 0, v = 0. The light at any point has a closed
/// form.
///
/// The panels are off-centre, so the four corners have different light: a swapped or
/// mirrored axis reads a value that belongs to another corner.
#[test]
fn every_corner_reads_the_light_of_its_own_place() {
    let mut input = empty(Sky::None);
    let ground = Quad {
        corner: [0.0, 0.0, 0.0],
        u: [3.0, 0.0, 0.0],
        v: [0.0, 0.0, 2.0],
    };
    // u x v points down, so the faces are turned over.
    let first = add(&mut input, "first", ground.flipped(), matte([0.5; 3]));
    let second = add(&mut input, "second", ground.flipped(), matte([0.5; 3]));
    receive(&mut input, first, 16, 6.0, BakeSide::Front);
    receive(&mut input, second, 16, 6.0, BakeSide::Front);
    input.instances[second].world_from_local = [
        [-1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, -1.0, 0.0],
        [13.0, 0.0, 2.0, 1.0],
    ];
    // Both panels in world space: the x range, and the z range.
    let panels = [([-1.0, 1.3], [1.0, 3.0]), ([12.0, 14.0], [1.2, 3.0])];
    for (name, (x, z)) in ["third", "fourth"].into_iter().zip(panels) {
        let panel = common::floor(x.map(|v| v as f32), z.map(|v| v as f32), HEIGHT as f32);
        add(&mut input, name, panel.mesh(), unlit([1.0; 3]));
    }
    let output = baked(&input, &settings(16_384, 1));
    let [one, other] = &output.regions[..] else {
        panic!("two receivers")
    };
    // Both are in one map, so at least one offset is not 0.
    assert_eq!((one.lightmap, one.size), (other.lightmap, other.size));
    assert_ne!(one.origin, other.origin);

    let light = |instance: usize, [u, v]: [f64; 2]| {
        let (x, z) = (3.0 * u, 2.0 * v);
        let place = if instance == first {
            [x, z]
        } else {
            [13.0 - x, 2.0 - z]
        };
        panels
            .iter()
            .map(|&(x, z)| form_factor(place, x, z, HEIGHT))
            .sum::<f64>()
    };
    let places = [0.1, 0.9].map(|v| [0.1, 0.35, 0.9].map(|u| [u, v]));
    for instance in [first, second] {
        for uv2 in places.into_iter().flatten() {
            let (value, expected) = (sample(&output, instance, uv2), light(instance, uv2));
            // The noise and the bilinear interpolation stay below 4% in the darkest corner.
            assert!(
                (value - expected).abs() <= 0.06 * expected,
                "instance {instance} at {uv2:?}: {value} instead of {expected}"
            );
        }
        // The corners differ by far more than the tolerance under every other reading.
        for [u, v] in [[0.1, 0.1], [0.1, 0.9], [0.9, 0.1], [0.9, 0.9]] {
            let right = light(instance, [u, v]);
            for wrong in [[1.0 - u, v], [u, 1.0 - v]] {
                assert!((light(instance, wrong) - right).abs() > 0.3 * right);
            }
        }
        let (right, swapped) = (light(instance, [0.1, 0.9]), light(instance, [0.9, 0.1]));
        assert!((swapped - right).abs() > 0.3 * right);
    }
}
