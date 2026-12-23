//! Which side of a surface gets light, and which texels lie inside solid meshes
//! (`docs/decisions/lightmap-baker.md`, decision 4).
mod common;

use common::{
    IDENTITY, Quad, add, baked, cuboid, empty, floor, light, matte, receive, region, settings,
};
use engine_lightmap::{
    BakeInput, BakeLightShape, BakeMesh, BakeOutput, BakeSide, BakeWarning, Sky,
};

/// Largest relative difference between two bakes of the same light.
const TOLERANCE: f64 = 0.03;

/// How a surface of the room is wound, and which side of it is baked.
#[derive(Clone, Copy)]
struct Winding {
    inwards: bool,
    side: BakeSide,
}

/// A closed room of 4 m x 3 m x 4 m made of open planes, with a lamp. The floor is instance 0.
fn plane_room(ground: Winding, walls: Winding) -> BakeInput {
    let mut input = empty(Sky::None);
    let (x, y, z) = ([4.0, 0.0, 0.0], [0.0, 3.0, 0.0], [0.0, 0.0, 4.0]);
    let near = [-2.0, 0.0, -2.0];
    // Every quad is wound inwards: `u x v` points into the room.
    let quads = [
        ("floor", near, z, x, 16.0),
        ("back", near, x, y, 12.0),
        ("left", near, y, z, 12.0),
        ("ceiling", [-2.0, 3.0, -2.0], x, z, 16.0),
        ("front", [-2.0, 0.0, 2.0], y, x, 12.0),
        ("right", [2.0, 0.0, -2.0], z, y, 12.0),
    ];
    for (index, (name, corner, u, v, area)) in quads.into_iter().enumerate() {
        let Winding { inwards, side } = if index == 0 { ground } else { walls };
        let quad = Quad { corner, u, v };
        let mesh = if inwards { quad.mesh() } else { quad.flipped() };
        let instance = add(&mut input, name, mesh, matte([0.6, 0.5, 0.4]));
        receive(&mut input, instance, 8, area, side);
    }
    input.lights = vec![light(
        BakeLightShape::Point {
            position: [0.8, 1.8, -0.5],
            range: 9.0,
        },
        [6.0, 5.0, 4.0],
    )];
    input
}

/// Compares the light of an instance texel by texel.
fn assert_same_light(one: &BakeOutput, other: &BakeOutput, instance: usize) {
    let (one, other) = (region(one, instance), region(other, instance));
    assert_eq!(one.0, other.0);
    for (index, (one, other)) in one.1.iter().zip(&other.1).enumerate() {
        for (one, other) in one.iter().zip(other) {
            assert!(*one > 0.0, "texel {index} is black");
            assert!(
                (one - other).abs() <= TOLERANCE * one,
                "texel {index}: {one}, {other}"
            );
        }
    }
}

fn is_black(output: &BakeOutput, instance: usize) -> bool {
    let (_, texels) = region(output, instance);
    texels.iter().all(|texel| *texel == [0.0; 3])
}

/// The renderer draws both faces, so all three rooms look the same from inside.
#[test]
fn a_room_of_planes_is_lit_the_same_however_it_is_wound() {
    let (front, back) = (BakeSide::Front, BakeSide::Back);
    let inwards = Winding {
        inwards: true,
        side: front,
    };
    let settings = settings(1024, 2);
    let expected = baked(&plane_room(inwards, inwards), &settings);
    assert!(expected.warnings.is_empty(), "{:?}", expected.warnings);

    let outwards = Winding {
        inwards: false,
        side: back,
    };
    let turned = baked(&plane_room(outwards, outwards), &settings);
    for instance in 0..6 {
        assert_same_light(&expected, &turned, instance);
    }
    assert!(turned.warnings.is_empty(), "{:?}", turned.warnings);

    // The walls are baked on the side that the lamp does not reach. They still reflect inside.
    let wrong_side = Winding {
        inwards: false,
        side: front,
    };
    let mixed = baked(&plane_room(inwards, wrong_side), &settings);
    assert_same_light(&expected, &mixed, 0);
    assert!((1..6).all(|wall| is_black(&mixed, wall)));
    let named: Vec<&str> = mixed
        .warnings
        .iter()
        .map(|warning| match warning {
            BakeWarning::BlackRegion { entity } => entity.as_str(),
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert_eq!(named, ["back", "left", "ceiling", "front", "right"]);
}

/// An authored normal decides the front, whatever the winding.
#[test]
fn authored_normals_decide_the_front() {
    let mut input = empty(Sky::Constant([1.0; 3]));
    let quad = floor([-2.0, 2.0], [-2.0, 2.0], 0.0);
    let mut downwards = quad.flipped();
    downwards.normals = vec![[0.0, 1.0, 0.0]; 4];
    let ground = add(&mut input, "ground", downwards, matte([0.5; 3]));
    receive(&mut input, ground, 8, 16.0, BakeSide::Front);
    // Black, a hand below the floor.
    let below = floor([-9.0, 9.0], [-9.0, 9.0], -0.1);
    add(&mut input, "under", below.mesh(), matte([0.0; 3]));
    let (_, texels) = region(&baked(&input, &settings(256, 1)), ground);
    assert!(texels.iter().all(|texel| *texel == [1.0; 3]));

    receive(&mut input, ground, 8, 16.0, BakeSide::Back);
    let (_, texels) = region(&baked(&input, &settings(256, 1)), ground);
    assert!(texels.iter().all(|texel| texel[0] < 0.1));
}

/// A floor of 4 m x 4 m with 16 x 16 texels under an even sky, and a box of 1 m that stands in
/// its middle on 4 x 4 texels.
fn crate_on_a_floor(mesh: BakeMesh, mirrored: bool) -> BakeOutput {
    let mut input = empty(Sky::Constant([1.0; 3]));
    let ground = floor([-2.0, 2.0], [-2.0, 2.0], 0.0);
    let ground = add(&mut input, "ground", ground.mesh(), matte([0.5; 3]));
    receive(&mut input, ground, 16, 16.0, BakeSide::Front);
    let cargo = add(&mut input, "crate", mesh, matte([0.5; 3]));
    if mirrored {
        input.instances[cargo].world_from_local[0][0] = -1.0;
    }
    baked(&input, &settings(256, 2))
}

/// Whether a texel of that floor lies under the box.
fn is_under(index: usize) -> bool {
    (6..10).contains(&(index % 16)) && (6..10).contains(&(index / 16))
}

#[test]
fn texels_under_a_crate_take_the_light_around_it() {
    let solid = || cuboid([-0.5, 0.0, -0.5], [0.5, 1.0, 0.5], true);
    for mirrored in [false, true] {
        let output = crate_on_a_floor(solid(), mirrored);
        assert_eq!(output.stats.filled_texels, 16);
        // 16 of 256 are few.
        assert!(output.warnings.is_empty(), "{:?}", output.warnings);
        let (_, texels) = region(&output, 0);
        // A side of the crate hides at most half of the sky from the floor beside it, and gives
        // some light back.
        for (index, texel) in texels.iter().enumerate() {
            assert!(
                (0.4..=1.0).contains(&texel[0]),
                "texel {index}: {}",
                texel[0]
            );
        }
    }
}

/// A box wound inwards is a room and not a solid. Its floor is a place for light, but there is
/// none, so the texels are valid and black.
#[test]
fn texels_in_an_inverted_box_are_not_filled() {
    for mirrored in [false, true] {
        let room = cuboid([-0.5, 0.0, -0.5], [0.5, 1.0, 0.5], false);
        let output = crate_on_a_floor(room, mirrored);
        assert_eq!(output.stats.filled_texels, 0);
        assert!(output.warnings.is_empty(), "{:?}", output.warnings);
        let (_, texels) = region(&output, 0);
        for (index, texel) in texels.iter().enumerate() {
            assert_eq!(*texel == [0.0; 3], is_under(index), "texel {index}");
        }
    }
}

/// A mirroring transform turns the winding of a receiver around, but not its front.
#[test]
fn a_mirrored_floor_is_lit_from_above() {
    let bake = |mirrored: bool| {
        let mut input = plane_room(
            Winding {
                inwards: true,
                side: BakeSide::Front,
            },
            Winding {
                inwards: true,
                side: BakeSide::Front,
            },
        );
        if mirrored {
            // The floor of the room is symmetric in x.
            input.instances[0].world_from_local[0][0] = -1.0;
        }
        region(&baked(&input, &settings(4096, 1)), 0).1
    };
    let (plain, mirrored) = (bake(false), bake(true));
    // u runs along z and v along x, so the rows are swapped. The noise differs: about 2% per
    // texel for both bakes together.
    for (index, texel) in plain.iter().enumerate() {
        let (column, row) = (index % 8, index / 8);
        let other = mirrored[(7 - row) * 8 + column];
        assert!(texel[0] > 0.0);
        assert!(
            (texel[0] - other[0]).abs() <= 0.1 * texel[0],
            "texel {index}"
        );
    }
}

/// A floor in a closed box with a lamp. If the box is wound outwards, every texel lies inside a
/// solid. There is nothing to fill from, so the floor keeps its light, with a warning.
#[test]
fn a_floor_inside_an_outward_box_keeps_its_light_and_warns() {
    let bake = |outward: bool| {
        let mut input = empty(Sky::Constant([3.0; 3]));
        let ground = floor([-1.0, 1.0], [-1.0, 1.0], 0.5);
        let ground = add(&mut input, "ground", ground.mesh(), matte([0.5; 3]));
        receive(&mut input, ground, 8, 4.0, BakeSide::Front);
        let room = cuboid([-2.0, 0.0, -2.0], [2.0, 3.0, 2.0], outward);
        add(&mut input, "room", room, matte([0.6; 3]));
        input.lights = vec![light(
            BakeLightShape::Point {
                position: [0.3, 2.0, 0.1],
                range: 9.0,
            },
            [6.0; 3],
        )];
        baked(&input, &settings(256, 2))
    };
    let (outward, inward) = (bake(true), bake(false));
    assert_same_light(&inward, &outward, 0);
    assert!(inward.warnings.is_empty(), "{:?}", inward.warnings);
    let entity = "ground".to_owned();
    assert_eq!(
        outward.warnings,
        vec![BakeWarning::RegionInsideSolid { entity }]
    );
    assert_eq!(outward.stats.filled_texels, 0);
}

/// The author of a closed room that is wound outwards and baked on its back wants the inside. A
/// crate in it, whose texels would otherwise be the only valid ones, changes nothing.
#[test]
fn a_box_baked_on_its_back_is_a_room() {
    let mut input = empty(Sky::None);
    let ground = floor([-1.0, 1.0], [-1.0, 1.0], 0.5);
    let ground = add(&mut input, "ground", ground.mesh(), matte([0.5; 3]));
    receive(&mut input, ground, 8, 4.0, BakeSide::Front);
    let mut room = cuboid([-2.0, 0.0, -2.0], [2.0, 3.0, 2.0], true);
    // Each of the six faces in a column of its own.
    room.uv2 = (0..24)
        .map(|vertex| {
            let [u, v] = room.uv[vertex];
            [((vertex / 4) as f32 + 0.25 + 0.5 * u) / 6.0, v]
        })
        .collect();
    let room = add(&mut input, "room", room, matte([0.6; 3]));
    receive(&mut input, room, 48, 80.0, BakeSide::Back);
    let cargo = cuboid([1.2, 0.0, 1.2], [1.8, 0.6, 1.8], true);
    add(&mut input, "crate", cargo, matte([0.5; 3]));
    input.lights = vec![light(
        BakeLightShape::Point {
            position: [0.3, 2.0, 0.1],
            range: 9.0,
        },
        [6.0; 3],
    )];
    let output = baked(&input, &settings(64, 1));
    assert!(output.warnings.is_empty(), "{:?}", output.warnings);
    // Only texels of the room under the crate are filled.
    assert!(output.stats.filled_texels > 0);
    assert!(output.stats.filled_texels < output.stats.covered_texels / 50);
    assert!(!is_black(&output, room));
}

/// The first 8 of 20 columns of texels lie in a building: the floor is 5 m long, and the building
/// reaches 2 m over it.
#[test]
fn a_floor_partly_under_a_building_warns() {
    let mut input = empty(Sky::Constant([1.0; 3]));
    let ground = floor([0.0, 5.0], [0.0, 4.0], 0.0);
    let ground = add(&mut input, "ground", ground.mesh(), matte([0.5; 3]));
    receive(&mut input, ground, 20, 20.0, BakeSide::Front);
    let building = cuboid([-1.0, -1.0, -1.0], [2.0, 3.0, 5.0], true);
    add(&mut input, "building", building, matte([0.5; 3]));
    assert_eq!(input.instances[ground].world_from_local, IDENTITY);
    let output = baked(&input, &settings(64, 1));
    assert_eq!(output.stats.covered_texels, 400);
    assert_eq!(output.stats.filled_texels, 160);
    match output.warnings.as_slice() {
        [BakeWarning::LargeFill { entity, share }] => {
            assert_eq!(entity, "ground");
            assert!((share - 0.4).abs() < 1.0e-6);
        }
        other => panic!("unexpected {other:?}"),
    }
}
