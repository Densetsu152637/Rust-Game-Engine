//! The baker against the brute-force integrator of `common/integrator.rs`.
//!
//! The scenes with a single feature have a floor that receives and a wall that is lit. Nothing
//! else shines, so all light in the map comes from the feature under test: a missing term, one
//! that counts twice or a wrong pi is an error of the size of that factor.
mod common;

use common::integrator::Integrator;
use common::{Quad, add, baked, empty, floor, light, matte, receive, region, settings, unlit};
use engine_lightmap::{
    BakeInput, BakeLight, BakeLightShape, BakeMaterial, BakeSide, BakeTexture, Sky,
};

const EDGE: usize = 8;
/// The floor that receives, 4 m x 4 m.
const FLOOR: [[f32; 2]; 2] = [[-2.0, 2.0], [-2.0, 2.0]];

/// Bakes and integrates the receiving floor, which is instance 0, and compares them per channel:
/// the root mean square error within 5% of the mean, and the means within 2%. The noise of both
/// together is about 3% and 0.7% in the noisiest scene. Returns the mean of the reference.
fn compare(name: &str, input: &BakeInput, bounces: u32) -> [f64; 3] {
    let output = baked(input, &settings(4096, bounces));
    let (edge, texels) = region(&output, 0);
    assert_eq!(edge, EDGE);
    let expected = integrate(input, bounces);
    let means = mean(&expected);
    [0, 1, 2].map(|channel| {
        let count = texels.len() as f64;
        let mean = means[channel];
        let errors = texels
            .iter()
            .zip(&expected)
            .map(|(texel, expected)| texel[channel] - expected[channel]);
        let bias = errors.clone().sum::<f64>() / count;
        let rms = (errors.map(|error| error * error).sum::<f64>() / count).sqrt();
        assert!(
            mean > 0.0,
            "{name}: channel {channel} of the reference is black"
        );
        assert!(
            bias.abs() <= 0.02 * mean && rms <= 0.05 * mean,
            "{name}, channel {channel}: bias {:.2}%, RMSE {:.2}% of {mean}",
            100.0 * bias / mean,
            100.0 * rms / mean
        );
        mean
    })
}

/// The reference for every texel of the floor.
fn integrate(input: &BakeInput, bounces: u32) -> Vec<[f64; 3]> {
    let integrator = Integrator::new(input, bounces);
    let ground = floor(FLOOR[0], FLOOR[1], 0.0);
    (0..EDGE * EDGE)
        .map(|index| {
            let point = ground.texel(EDGE, index % EDGE, index / EDGE);
            integrator.texel(point, [0.0, 1.0, 0.0], 64, index as u64)
        })
        .collect()
}

fn mean(texels: &[[f64; 3]]) -> [f64; 3] {
    [0, 1, 2]
        .map(|channel| texels.iter().map(|texel| texel[channel]).sum::<f64>() / texels.len() as f64)
}

/// The floor, and a wall of 4 m x 3 m along its edge at z = -2 that faces +z. The u axis of the
/// wall points along x, and v = 0 is its top.
fn corner(sky: Sky, wall: BakeMaterial) -> BakeInput {
    let mut input = empty(sky);
    let ground = floor(FLOOR[0], FLOOR[1], 0.0);
    let ground = add(&mut input, "a floor", ground.mesh(), matte([0.6; 3]));
    receive(&mut input, ground, EDGE, 16.0, BakeSide::Front);
    let quad = Quad {
        corner: [-2.0, 3.0, -2.0],
        u: [4.0, 0.0, 0.0],
        v: [0.0, -3.0, 0.0],
    };
    // u x v points along -z.
    add(&mut input, "b wall", quad.flipped(), wall);
    input
}

/// Adds a panel of 2 m x 1.5 m that stands 1 m in front of the wall.
fn add_panel(input: &mut BakeInput, cast_shadows: bool) {
    let panel = Quad {
        corner: [-1.5, 0.5, -1.0],
        u: [2.0, 0.0, 0.0],
        v: [0.0, 1.5, 0.0],
    };
    let material = BakeMaterial {
        cast_shadows,
        ..matte([0.3; 3])
    };
    add(input, "c panel", panel.mesh(), material);
}

fn unit(vector: [f32; 3]) -> [f32; 3] {
    let length = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
    vector.map(|value| value / length)
}

/// From above and in front of the wall.
fn sun() -> BakeLight {
    let toward = unit([0.3, 0.5, 1.0]);
    light(BakeLightShape::Directional { toward }, [3.0, 2.0, 1.0])
}

fn with_lights(lights: Vec<BakeLight>) -> BakeInput {
    let mut input = corner(Sky::None, matte([0.7, 0.5, 0.4]));
    input.lights = lights;
    input
}

#[test]
fn a_coloured_room_with_every_source_and_three_bounces() {
    let mut input = empty(Sky::Constant([0.2, 0.3, 0.5]));
    let ground = floor(FLOOR[0], FLOOR[1], 0.0);
    let ground = add(&mut input, "floor", ground.mesh(), matte([0.6; 3]));
    receive(&mut input, ground, EDGE, 16.0, BakeSide::Front);
    // Open to the sky at z = 2.
    let up = [0.0, 3.0, 0.0];
    let walls = [
        ("back", [-2.0, 0.0, -2.0], [4.0, 0.0, 0.0], up, [0.7; 3]),
        (
            "left",
            [-2.0, 0.0, -2.0],
            [0.0, 0.0, 4.0],
            up,
            [0.8, 0.1, 0.1],
        ),
        (
            "right",
            [2.0, 0.0, -2.0],
            [0.0, 0.0, 4.0],
            up,
            [0.1, 0.7, 0.1],
        ),
        (
            "top",
            [-2.0, 3.0, -2.0],
            [4.0, 0.0, 0.0],
            [0.0, 0.0, 4.0],
            [0.7; 3],
        ),
    ];
    for (name, corner, u, v, tint) in walls {
        add(&mut input, name, Quad { corner, u, v }.mesh(), matte(tint));
    }
    let panel = floor([-1.75, -0.25], [-0.75, 0.75], 2.0);
    add(&mut input, "panel", panel.mesh(), unlit([0.9, 0.6, 0.3]));
    input.lights = vec![light(
        BakeLightShape::Point {
            position: [1.0, 1.5, 0.5],
            range: 8.0,
        },
        [4.0, 3.0, 2.0],
    )];
    let all = compare("room", &input, 3);

    // Light adds up. Each source alone gives far more than the tolerance, so none can be missing
    // or count twice.
    let mut lamp = input.clone();
    lamp.sky = Sky::None;
    let mut panel = lamp.clone();
    panel.lights.clear();
    lamp.instances.last_mut().unwrap().material = matte([0.0; 3]);
    for source in [lamp, panel] {
        for (part, all) in mean(&integrate(&source, 3)).into_iter().zip(all) {
            assert!((0.08..0.75).contains(&(part / all)), "{part} of {all}");
        }
    }
}

#[test]
fn directional_light() {
    compare("directional", &with_lights(vec![sun()]), 1);
}

/// Most of the wall lies between the cones: at 2.5 m, the inner one is 0.4 m and the outer one
/// 3 m wide.
#[test]
fn spot_light_between_its_cones() {
    let spot = BakeLightShape::Spot {
        position: [0.5, 1.2, 0.5],
        direction: unit([-0.1, 0.0, -1.0]),
        range: 9.0,
        cos_inner: 0.996,
        cos_outer: 0.64,
    };
    compare("spot", &with_lights(vec![light(spot, [9.0, 7.0, 5.0])]), 1);
}

/// The same lamp with one lit face and with two. A second wall behind it, which only the second
/// face lights, makes the difference. The lamp is long and close to the wall: turned by 90
/// degrees, it would give the floor 30% less.
#[test]
fn rectangle_with_one_and_with_two_faces() {
    let means = [false, true].map(|two_sided| {
        let lamp = BakeLightShape::Rectangle {
            center: [-0.5, 0.9, -1.2],
            direction: [0.0, 0.0, -1.0],
            tangent: [1.0, 0.0, 0.0],
            half_size: [1.3, 0.1],
            range: 6.0,
            two_sided,
        };
        let mut input = with_lights(vec![light(lamp, [5.0, 4.0, 3.0])]);
        let front = Quad {
            corner: [-2.0, 0.0, 2.0],
            u: [4.0, 0.0, 0.0],
            v: [0.0, 3.0, 0.0],
        };
        add(&mut input, "c front", front.mesh(), matte([0.7; 3]));
        compare("rectangle", &input, 1)
    });
    assert!(means[1][2] > 1.25 * means[0][2]);
}

/// The wall is 3 m away, 0.9 of the range, where the window leaves `(1 - 0.9^4)^2 = 0.12`.
#[test]
fn point_light_near_the_end_of_its_range() {
    let lamp = BakeLightShape::Point {
        position: [0.0, 1.5, 1.0],
        range: 3.0 / 0.9,
    };
    compare(
        "range",
        &with_lights(vec![light(lamp, [90.0, 70.0, 50.0])]),
        1,
    );
}

/// More than four lights, so each bounce chooses one. Their colours and places differ.
#[test]
fn many_lights_of_which_one_is_chosen() {
    let mut lights: Vec<BakeLight> = (0..5_u8)
        .map(|index| {
            let x = f32::from(index) - 2.0;
            let lamp = BakeLightShape::Point {
                position: [x, 1.0 + 0.3 * x, -0.5],
                range: 6.0,
            };
            let color = [1.0 + x / 3.0, 1.0, 1.0 - x / 3.0];
            light(lamp, color)
        })
        .collect();
    lights.push(sun());
    let sum = compare("many lights", &with_lights(lights.clone()), 1);
    // The sun alone would not be mistaken for all of them.
    let sun = compare("the last light", &with_lights(vec![sun()]), 1);
    assert!((0..3).all(|channel| sun[channel] < 0.85 * sum[channel]));
}

/// Two by two texels that differ along both axes, vertex colours that differ between the corners,
/// and a tint.
#[test]
fn base_colour_texture_with_vertex_colours_and_tint() {
    let mut input = corner(Sky::None, matte([0.9, 0.8, 1.0]));
    input.lights = vec![sun()];
    input.textures.push(BakeTexture {
        size: [2, 2],
        pixels: vec![
            250, 60, 30, 255, 60, 220, 90, 255, //
            40, 80, 240, 255, 188, 188, 60, 255,
        ],
    });
    input.instances[1].material.base_color = Some(0);
    input.meshes[1].colors = vec![[1.0, 0.5, 1.0], [0.2, 1.0, 1.0], [1.0; 3], [0.6, 0.9, 0.3]];
    compare("texture", &input, 1);
}

/// `1 - 0.7` of the light is left to reflect diffusely.
#[test]
fn metallic_factor() {
    let metal = BakeMaterial {
        metallic: 0.7,
        ..matte([0.7, 0.5, 0.4])
    };
    let mut input = corner(Sky::None, metal);
    input.lights = vec![sun()];
    compare("metallic", &input, 1);
}

/// The metal is in the blue channel, not decoded from sRGB. The other channels hold decoys.
#[test]
fn metallic_texture() {
    let metal = BakeMaterial {
        metallic: 0.8,
        metallic_roughness: Some(0),
        ..matte([0.7, 0.5, 0.4])
    };
    let mut input = corner(Sky::None, metal);
    input.lights = vec![sun()];
    input.textures.push(BakeTexture {
        size: [2, 2],
        pixels: vec![
            255, 255, 0, 255, 0, 128, 250, 0, //
            0, 0, 130, 255, 255, 30, 60, 255,
        ],
    });
    compare("metallic texture", &input, 1);
}

/// A panel in front of the wall blocks the lamp, unless the lamp or the panel says otherwise. It
/// always blocks the light between the wall and the floor.
#[test]
fn shadows_follow_the_flags_of_the_light_and_of_the_mesh() {
    let lamp = || {
        let shape = BakeLightShape::Point {
            position: [-0.5, 1.25, -0.6],
            range: 10.0,
        };
        light(shape, [3.0, 2.0, 1.0])
    };
    let bake = |name: &str, light_shadows: bool, mesh_shadows: bool| {
        let mut input = with_lights(vec![lamp()]);
        input.lights[0].casts_shadows = light_shadows;
        add_panel(&mut input, mesh_shadows);
        compare(name, &input, 1)[0]
    };
    let blocked = bake("both cast shadows", true, true);
    let through_light = bake("the light casts none", false, true);
    let through_mesh = bake("the panel casts none", true, false);
    // The two flags do the same here, and the shadow makes a difference.
    assert!((through_light - through_mesh).abs() < 0.03 * through_light);
    assert!(blocked < 0.8 * through_light);
}

/// Six different faces of two by two texels that differ too, turned about a skew axis and scaled.
/// Part of the sky is seen by the floor itself and part after a bounce from the wall.
#[test]
fn turned_and_scaled_cube_sky() {
    let faces = [0, 1, 2, 3, 4, 5].map(|face| {
        (0..4)
            .map(|texel| {
                let step = (face * 4 + texel) as f32;
                // Three channels in different orders, from 0.1 to about 2.
                [
                    0.1 + 0.08 * step,
                    2.0 - 0.08 * step,
                    0.1 + 0.08 * ((step * 7.0) % 24.0),
                ]
            })
            .collect()
    });
    let length = (0.3_f32 * 0.3 + 0.5 * 0.5 + 0.2 * 0.2 + 0.7 * 0.7).sqrt();
    let sky = Sky::Cube {
        edge: 2,
        faces,
        rotation: [0.3, 0.5, -0.2, 0.7].map(|value| value / length),
        intensity: 0.7,
    };
    compare("cube", &corner(sky, matte([0.7, 0.5, 0.4])), 1);
}
