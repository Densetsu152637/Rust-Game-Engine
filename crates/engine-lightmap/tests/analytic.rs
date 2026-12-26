//! Scenes with a closed-form answer. Every expected value is derived in the comment of its test.
mod common;

use common::{
    add, baked, cuboid, empty, floor, form_factor, light, matte, receive, region, settings,
};
use engine_lightmap::{BakeLightShape, BakeMesh, BakeSettings, BakeSide, Sky, SkyMode};
use std::f64::consts::PI;

/// Checks every texel and channel against `expected`, which gets the column and row.
fn assert_texels(
    (edge, texels): &(usize, Vec<[f64; 3]>),
    tolerance: f64,
    expected: impl Fn(usize, usize) -> [f64; 3],
) {
    assert_eq!(texels.len(), edge * edge);
    for (index, texel) in texels.iter().enumerate() {
        let (column, row) = (index % edge, index / edge);
        for (value, expected) in texel.iter().zip(expected(column, row)) {
            assert!(
                (value - expected).abs() <= tolerance * expected,
                "texel {column}, {row}: {value} instead of {expected}"
            );
        }
    }
}

/// Every direction above an open plane sees the sky, so `T = 1/pi * L * integral of cos dw`.
/// The integral over the hemisphere is pi, and the texel holds `L` itself. Without the division
/// by pi it would hold 3.14 times as much.
#[test]
fn an_open_plane_holds_the_radiance_of_an_even_sky() {
    let radiance = [0.25_f32, 1.0, 3.5];
    let mut input = empty(Sky::Constant(radiance));
    let ground = floor([-2.0, 2.0], [-1.0, 3.0], 0.0);
    let ground = add(&mut input, "ground", ground.mesh(), matte([0.8; 3]));
    receive(&mut input, ground, 8, 16.0, BakeSide::Front);
    let output = baked(&input, &settings(64, 4));
    let expected = radiance.map(f64::from);
    assert_texels(&region(&output, ground), 1.0e-5, |_, _| expected);
    // Nothing varies, and no ray comes back.
    assert_eq!(output.stats.noise, 0.0);
    assert_eq!(output.stats.rays, 64 * 64);
    assert_eq!(
        (output.stats.covered_texels, output.stats.filled_texels),
        (64, 0)
    );
    assert!(output.warnings.is_empty(), "{:?}", output.warnings);

    // A sky that the renderer draws is not in the map.
    let realtime = BakeSettings {
        sky: SkyMode::Realtime,
        ..settings(2, 1)
    };
    let output = baked(&input, &realtime);
    assert_texels(&region(&output, ground), 0.0, |_, _| [0.0; 3]);
}

/// An open plane has no bounce. Only the selected sun adds its irradiance divided by pi.
#[test]
fn only_fully_baked_lights_contribute_directly() {
    let mut input = empty(Sky::Constant([0.5; 3]));
    let ground = floor([-2.0, 2.0], [-2.0, 2.0], 0.0);
    let ground = add(&mut input, "ground", ground.mesh(), matte([0.8; 3]));
    receive(&mut input, ground, 8, 16.0, BakeSide::Front);
    input.lights = vec![
        light(
            BakeLightShape::Directional {
                toward: [0.0, 1.0, 0.0],
            },
            [9.0; 3],
        ),
        light(
            BakeLightShape::Point {
                position: [0.0, 1.0, 0.0],
                range: 10.0,
            },
            [9.0; 3],
        ),
    ];
    let output = baked(&input, &settings(64, 4));
    assert_texels(&region(&output, ground), 1.0e-5, |_, _| [0.5; 3]);

    input.lights[0].direct = true;
    let output = baked(&input, &settings(64, 1));
    let expected = 0.5 + 9.0 / std::f64::consts::PI;
    assert_texels(&region(&output, ground), 1.0e-5, |_, _| [expected; 3]);
}

/// A panel that emits the radiance `Le` gives a patch of the floor the irradiance `pi * Le * F`,
/// where `F` is the form factor from the patch to the panel. The texel is `Le * F`.
///
/// The second scene is the same 100 km away, where the positions of the texels are rounded to
/// 8 mm and those of the scene are not.
#[test]
fn an_unlit_panel_lights_the_floor_by_its_form_factor() {
    let emitted = [0.8_f64, 0.4, 0.2];
    for shift in [0.0_f32, 100_000.0] {
        let mut input = empty(Sky::None);
        let ground = floor([-0.25, 1.25], [-0.5, 1.0], 0.0);
        let panel = floor([-1.0, 1.0], [-1.0, 1.0], 1.0);
        let receiver = add(&mut input, "ground", ground.mesh(), matte([0.8; 3]));
        // It is seen from below, so this is its back: a panel emits on both faces.
        let tint = emitted.map(|value| value as f32);
        add(&mut input, "panel", panel.mesh(), common::unlit(tint));
        receive(&mut input, receiver, 8, 2.25, BakeSide::Front);
        for instance in &mut input.instances {
            instance.world_from_local[3] = [shift, 0.0, -shift, 1.0];
        }
        let output = baked(&input, &settings(4096, 1));
        let tolerance = if shift == 0.0 { 0.02 } else { 0.03 };
        assert_texels(&region(&output, receiver), tolerance, |column, row| {
            let [x, _, z] = ground.texel(8, column, row);
            let factor = form_factor([x, z], [-1.0, 1.0], [-1.0, 1.0], 1.0);
            emitted.map(|value| value * factor)
        });
        // Independent samples would have the noise sqrt((1 - F) / F / 4096), 1.4% at F = 0.55.
        assert!(output.stats.noise > 0.0 && output.stats.noise < 0.02);
    }
}

/// The inside of a sphere of the given radius around the origin, wound inwards. u is the
/// longitude and v the polar angle. With odd numbers of columns and rows, no vertex falls on the
/// centre of a texel of an even region.
fn sphere(radius: f64, columns: u32, rows: u32) -> BakeMesh {
    let mut mesh = cuboid([0.0; 3], [1.0; 3], false);
    mesh.positions.clear();
    mesh.indices.clear();
    let mut uv = Vec::new();
    for row in 0..=rows {
        for column in 0..=columns {
            let [u, v] = [
                f64::from(column) / f64::from(columns),
                f64::from(row) / f64::from(rows),
            ];
            let (longitude, polar) = (2.0 * PI * u, PI * v);
            // sin(pi) is not quite 0. The poles are points.
            let ring = if row == 0 || row == rows {
                0.0
            } else {
                polar.sin()
            };
            let position = [longitude.cos() * ring, polar.cos(), longitude.sin() * ring];
            mesh.positions
                .push(position.map(|value| (value * radius) as f32));
            uv.push([u as f32, v as f32]);
        }
    }
    for row in 0..rows {
        for column in 0..columns {
            let first = row * (columns + 1) + column;
            let below = first + columns + 1;
            mesh.indices.extend([first, below, first + 1]);
            mesh.indices.extend([first + 1, below, below + 1]);
        }
    }
    mesh.colors = vec![[1.0; 3]; mesh.positions.len()];
    mesh.uv.clone_from(&uv);
    mesh.uv2 = uv;
    mesh
}

/// A lamp of `I` candela in the centre of a sphere gives every point of it the irradiance
/// `E0 = I / R^2 * (1 - (R / range)^4)^2`, at a right angle. The surface reflects the radiance
/// `a * E0 / pi` evenly. A point inside an even enclosure of the radiance `L` receives `pi * L`,
/// so the irradiance after one reflection is `a * E0`, after two `a^2 * E0`, and so on. The map
/// leaves out `E0`, so with `n` bounces a texel holds `E0 * (a + ... + a^n) / pi`.
///
/// At a = 0.5, a missing or an extra bounce changes the sum by at least 6%, and the window of the
/// range takes off 12%.
#[test]
fn a_lamp_in_a_sphere_fills_it_evenly() {
    let (radius, range, albedo) = (2.0_f64, 4.0_f64, 0.5_f64);
    let candela = [10.0_f64, 5.0, 2.0];
    let mut input = empty(Sky::None);
    let room = add(
        &mut input,
        "room",
        sphere(radius, 97, 49),
        matte([albedo as f32; 3]),
    );
    let area = 4.0 * PI * radius * radius;
    receive(&mut input, room, 24, area as f32, BakeSide::Front);
    input.lights = vec![light(
        BakeLightShape::Point {
            position: [0.0; 3],
            range: range as f32,
        },
        candela.map(|value| value as f32),
    )];
    let window = (1.0 - (radius / range).powi(4)).powi(2);
    for (bounces, sum) in [(1, 0.5), (2, 0.75), (3, 0.875)] {
        let output = baked(&input, &settings(64, bounces));
        let expected = candela.map(|value| value / (radius * radius) * window * sum / PI);
        assert_texels(&region(&output, room), 0.03, |_, _| expected);
        assert!(output.warnings.is_empty(), "{:?}", output.warnings);
    }
}
