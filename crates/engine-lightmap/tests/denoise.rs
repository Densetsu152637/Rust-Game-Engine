//! The denoiser: the noise that it removes from a bake, and the borders that no light crosses.
//!
//! The tests of the borders call the filter on made-up regions. The light on the right changes by
//! less than the noise, so the light itself gives the filter no reason to stop, and the left must
//! not change by a single bit.
mod common;

use common::{Quad, add, baked, empty, floor, matte, receive, region, settings, unlit};
use engine_bvh::rng::Pcg;
use engine_lightmap::denoise::{TracedRegion, denoise};
use engine_lightmap::texels::Texel;
use engine_lightmap::{BakeInput, BakeOutput, BakeSettings, BakeSide, LightmapError, Region, Sky};
use glam::Vec3;

fn denoised(samples: u32) -> BakeSettings {
    BakeSettings {
        denoise: true,
        ..settings(samples, 1)
    }
}

/// A black floor of 4 m x 4 m below a glowing panel, which reaches `half` metres from its middle.
/// Nothing reflects, so a texel is the share of its paths that find the panel.
fn floor_below_panel(edge: usize, half: f32) -> BakeInput {
    let mut input = empty(Sky::None);
    let ground = floor([-2.0, 2.0], [-2.0, 2.0], 0.0);
    let ground = add(&mut input, "floor", ground.mesh(), matte([0.0; 3]));
    receive(&mut input, ground, edge, 16.0, BakeSide::Front);
    let panel = floor([-half, half], [-half, half], 2.5);
    add(&mut input, "panel", panel.mesh(), unlit([1.0; 3]));
    input
}

fn light(output: &BakeOutput, instance: usize) -> Vec<f64> {
    let (_, texels) = region(output, instance);
    texels.iter().map(|texel| texel[0]).collect()
}

fn mean(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

fn rms_error(values: &[f64], reference: &[f64]) -> f64 {
    let squares = values.iter().zip(reference).map(|(a, b)| (a - b) * (a - b));
    mean(&squares.collect::<Vec<_>>()).sqrt()
}

/// Below the small panel, only 0.5% to 2.4% of the paths find it, so many texels are black and a few
/// hold most of the light. A trial of the filter outside this crate left 0.31 and 0.44 of the error.
/// The filter only exchanges light between texels, so the mean may change by rounding alone.
#[test]
fn it_halves_the_error_and_keeps_the_mean() {
    for (half, limit) in [(1.5, 0.5), (0.35, 0.6)] {
        let input = floor_below_panel(48, half);
        let reference = light(&baked(&input, &settings(4096, 1)), 0);
        let raw = light(&baked(&input, &settings(64, 1)), 0);
        let smooth = light(&baked(&input, &denoised(64)), 0);
        let (before, after) = (rms_error(&raw, &reference), rms_error(&smooth, &reference));
        assert!(
            after <= limit * before,
            "panel {half}: RMSE {before} became {after}"
        );
        let change = mean(&smooth) / mean(&raw) - 1.0;
        assert!(
            change.abs() <= 1.0e-4,
            "panel {half}: the mean changed by {:.4}%",
            100.0 * change
        );
    }
}

/// A share of 64 paths is a whole number of 64ths, and an average of several is not.
#[test]
fn without_it_a_bake_holds_what_the_tracer_found() {
    let input = floor_below_panel(24, 1.5);
    let is_share = |value: &f64| (value * 64.0).fract() == 0.0;
    let raw = baked(&input, &settings(64, 1));
    assert!(light(&raw, 0).iter().all(is_share));
    let smooth = baked(&input, &denoised(64));
    assert!(!light(&smooth, 0).iter().all(is_share));
    // The statistics are those of the trace.
    assert_eq!(raw.stats, smooth.stats);
}

/// The scene of the next two tests: a black wall over the line x = 0, longer and higher than any path to
/// the panel, which glows over the right side only.
fn add_wall_and_panel(input: &mut BakeInput) {
    let wall = Quad {
        corner: [0.0, 0.0, -50.0],
        u: [0.0, 0.0, 100.0],
        v: [0.0, 10.0, 0.0],
    };
    add(input, "wall", wall.mesh(), matte([0.0; 3]));
    let panel = floor([0.25, 1.75], [-1.0, 1.0], 1.0);
    add(input, "panel", panel.mesh(), unlit([1.0; 3]));
}

/// The floor is one piece, so only the light shows that there is a wall. The sample counts are those of
/// the presets, and one with less noise.
#[test]
fn no_light_crosses_a_wall_on_a_floor_of_one_piece() {
    let mut input = empty(Sky::None);
    let ground = floor([-2.0, 2.0], [-2.0, 2.0], 0.0);
    let ground = add(&mut input, "floor", ground.mesh(), matte([0.0; 3]));
    receive(&mut input, ground, 24, 16.0, BakeSide::Front);
    add_wall_and_panel(&mut input);
    for samples in [64, 256, 1024] {
        let raw = light(&baked(&input, &settings(samples, 1)), 0);
        let smooth = light(&baked(&input, &denoised(samples)), 0);
        assert_ne!(raw, smooth);
        // The rows run along x.
        let (dark, bright) = smooth.split_at(12 * 24);
        let most = dark.iter().copied().fold(0.0, f64::max);
        assert!(most == 0.0, "{samples} samples: {most} on the dark side");
        let before = mean(&raw[12 * 24..]);
        assert!((mean(bright) - before).abs() <= 1.0e-4 * before);
    }
}

/// With 2 samples, noise would explain any difference, but the floor has two regions.
#[test]
fn no_light_crosses_from_one_region_to_another() {
    let mut input = empty(Sky::None);
    for (name, across) in [("dark", [-2.0, 0.0]), ("lit", [0.0, 2.0])] {
        let ground = floor(across, [-1.0, 1.0], 0.0);
        let ground = add(&mut input, name, ground.mesh(), matte([0.0; 3]));
        receive(&mut input, ground, 12, 4.0, BakeSide::Front);
    }
    add_wall_and_panel(&mut input);
    let output = baked(&input, &denoised(2));
    assert_eq!(output.regions[0].lightmap, output.regions[1].lightmap);
    assert!(light(&output, 0).iter().all(|value| *value == 0.0));
    assert!(light(&output, 1).iter().any(|value| *value > 0.0));
}

const WIDTH: u32 = 24;
const HEIGHT: u32 = 48;
/// The first column of the right side.
const MIDDLE: u32 = 12;
/// The first of the rows where a wall between the sides has a door.
const DOOR: u32 = 46;
/// Rows so far from the door that nothing gets there from it: a pass with the spacing `n` depends on
/// texels up to `4 n + 1` rows away, so all three on 31.
const FAR_ROWS: u32 = 12;
/// Metres from one texel to the next.
const STEP: f32 = 0.1;

/// Where a texel lies in space, and its normal; `None` for one that no triangle covers.
type Place = fn(f32, f32) -> Option<(Vec3, Vec3)>;

/// A level surface.
fn level(x: f32, z: f32) -> Option<(Vec3, Vec3)> {
    Some((Vec3::new(x, 0.0, z), Vec3::Y))
}

/// A region with 1 on the left and `right` on the right, and noise of up to `noise` in each half.
/// Every texel has a triangle of its own.
fn made_up(place: Place, right: f32, noise: f32) -> TracedRegion {
    let mut traced = TracedRegion {
        region: Region {
            instance: 0,
            lightmap: 0,
            origin: [0, 0],
            size: [WIDTH, HEIGHT],
        },
        texels: Vec::new(),
        halves: [Vec::new(), Vec::new()],
        valid: Vec::new(),
    };
    for triangle in 0..WIDTH * HEIGHT {
        let at = [triangle % WIDTH, triangle / WIDTH];
        let [x, z] = at.map(|index| (index as f32 + 0.5) * STEP);
        let Some((position, normal)) = place(x, z) else {
            continue;
        };
        traced.texels.push(Texel {
            at,
            triangle,
            position,
            normal,
            face_normal: normal,
        });
        let light = if at[0] < MIDDLE { 1.0 } else { right };
        let mut rng = Pcg::for_ray(7, triangle);
        for half in &mut traced.halves {
            half.push([light + noise * (2.0 * rng.next_f32() - 1.0); 3]);
        }
        traced.valid.push(true);
    }
    traced
}

/// The bits of both halves of the texels at some places.
fn bits(traced: &TracedRegion, is_there: impl Fn([u32; 2]) -> bool) -> Vec<[u32; 6]> {
    let [one, other] = &traced.halves;
    let lights = traced.texels.iter().zip(one.iter().zip(other));
    lights
        .filter(|(texel, _)| is_there(texel.at))
        .map(|(_, (one, other))| {
            let [a, b, c] = one.map(f32::to_bits);
            let [d, e, f] = other.map(f32::to_bits);
            [a, b, c, d, e, f]
        })
        .collect()
}

fn is_left(at: [u32; 2]) -> bool {
    at[0] < MIDDLE
}

/// Whether the light on the right has an effect on the first `rows` rows of the left, if the texels
/// at some places lie inside a solid.
fn light_reaches(place: Place, is_solid: fn([u32; 2]) -> bool, rows: u32) -> bool {
    let [one, other] = [1.1, 1.3].map(|right| {
        let mut traced = made_up(place, right, 0.9);
        for (texel, valid) in traced.texels.iter().zip(&mut traced.valid) {
            *valid = !is_solid(texel.at);
        }
        let is_seen = |at: [u32; 2]| is_left(at) && at[1] < rows;
        let before = bits(&traced, is_seen);
        denoise(&mut traced).unwrap();
        let after = bits(&traced, is_seen);
        assert_ne!(before, after, "the filter did nothing");
        after
    });
    one != other
}

/// Whether the light on the right has an effect on the left.
fn light_crosses(place: Place) -> bool {
    light_reaches(place, |_| false, HEIGHT)
}

#[test]
fn light_crosses_a_level_surface() {
    assert!(light_crosses(level));
}

/// On the right, the surface goes on upwards, as from a floor to a wall in one chart.
#[test]
fn no_light_crosses_a_crease() {
    let fold = MIDDLE as f32 * STEP;
    assert!((fold - 1.2).abs() < 1.0e-6);
    assert!(!light_crosses(|x, z| {
        if x < 1.2 {
            return level(x, z);
        }
        Some((Vec3::new(1.2, x - 1.2, z), Vec3::NEG_X))
    }));
}

/// The charts touch in the UV plane. The right one lies elsewhere at the same height, or right
/// below the place where the left one would go on.
#[test]
fn no_light_crosses_between_charts_that_touch() {
    assert!(!light_crosses(|x, z| {
        level(if x < 1.2 { x } else { x + 5.0 }, z)
    }));
    assert!(!light_crosses(|x, z| {
        let y = if x < 1.2 { 0.0 } else { -0.15 };
        Some((Vec3::new(x, y, z), Vec3::Y))
    }));
}

/// One column between the charts is free, and the taps of the later passes could jump over it.
#[test]
fn no_light_crosses_a_gap_between_charts() {
    assert!(!light_crosses(|x, z| {
        if (1.2..1.3).contains(&x) {
            return None;
        }
        level(x, z)
    }));
}

/// The two sides are one surface, because it goes around the end of the gap or of the solid wall. Light
/// may take that way, but not jump over the wall further up.
#[test]
fn light_goes_through_a_door_but_not_over_the_wall_beside_it() {
    let gap: Place = |x, z| {
        if (1.2..1.4).contains(&x) && z < 4.6 {
            return None;
        }
        level(x, z)
    };
    assert!((DOOR as f32 * STEP - 4.6).abs() < 1.0e-5);
    let straight = |at: [u32; 2]| (MIDDLE..MIDDLE + 2).contains(&at[0]) && at[1] < DOOR;
    // One texel in each row, which touch only at their corners.
    let jagged = |at: [u32; 2]| at[0] + at[1] % 2 == MIDDLE && at[1] < DOOR;
    type OnWall = fn([u32; 2]) -> bool;
    let walls: [(Place, OnWall); 3] = [(gap, |_| false), (level, straight), (level, jagged)];
    for (number, (place, is_solid)) in walls.into_iter().enumerate() {
        assert!(light_reaches(place, is_solid, HEIGHT), "wall {number}");
        assert!(!light_reaches(place, is_solid, FAR_ROWS), "wall {number}");
    }
}

#[test]
fn texels_inside_solids_are_neither_read_nor_changed() {
    let [one, other] = [1.1, 9.0].map(|right| {
        let mut traced = made_up(level, right, 0.9);
        for (texel, valid) in traced.texels.iter().zip(&mut traced.valid) {
            *valid = is_left(texel.at);
        }
        let before = bits(&traced, |at| !is_left(at));
        denoise(&mut traced).unwrap();
        assert_eq!(before, bits(&traced, |at| !is_left(at)));
        bits(&traced, is_left)
    });
    assert_eq!(one, other);

    let mut enclosed = made_up(level, 1.1, 0.9);
    enclosed.valid.fill(false);
    let before = enclosed.halves.clone();
    denoise(&mut enclosed).unwrap();
    assert_eq!(before, enclosed.halves);
}

/// The step is ten times as high as the noise. Any mixture would leave the range of its side.
#[test]
fn a_step_in_the_light_stays_sharp_while_both_sides_get_smooth() {
    let mut traced = made_up(level, 3.0, 0.2);
    let spread = |traced: &TracedRegion| {
        let [one, other] = &traced.halves;
        let lights = one
            .iter()
            .zip(other)
            .map(|(a, b)| f64::from(a[0] + b[0]) / 2.0);
        let errors = traced.texels.iter().zip(lights).map(|(texel, light)| {
            let truth = if texel.at[0] < MIDDLE { 1.0 } else { 3.0 };
            (light - truth).abs()
        });
        let errors: Vec<f64> = errors.collect();
        (mean(&errors), errors.into_iter().fold(0.0, f64::max))
    };
    let (before, _) = spread(&traced);
    denoise(&mut traced).unwrap();
    let (after, most) = spread(&traced);
    assert!(after <= 0.6 * before, "{before} became {after}");
    assert!(most <= 0.2, "{most}");
}

/// Two equal halves mean that there is no noise, whatever the light looks like.
#[test]
fn light_without_noise_stays_as_it_is() {
    let mut traced = made_up(level, 1.5, 0.9);
    traced.halves[1] = traced.halves[0].clone();
    let before = traced.halves.clone();
    denoise(&mut traced).unwrap();
    assert_eq!(before, traced.halves);
}

#[test]
fn any_finite_light_gives_finite_light() {
    let values = [f32::MAX, 0.0, f32::MIN_POSITIVE, 1.0, f32::from_bits(1)];
    for shift in 0..values.len() {
        let mut traced = made_up(level, 1.0, 0.0);
        let [one, other] = &mut traced.halves;
        for (index, light) in one.iter_mut().chain(other).enumerate() {
            *light = [0, 1, 2].map(|channel| values[(index * (shift + 1) + channel) % 5]);
        }
        denoise(&mut traced).unwrap();
        let mut lights = traced.halves.iter().flat_map(|half| half.as_flattened());
        assert!(lights.all(|light| light.is_finite() && *light >= 0.0));
    }
}

#[test]
fn small_and_broken_regions_do_not_panic() {
    let mut empty = made_up(|_, _| None, 1.0, 0.0);
    denoise(&mut empty).unwrap();
    empty.region.size = [0, 0];
    denoise(&mut empty).unwrap();

    let mut single = made_up(
        |x, z| if x.max(z) < STEP { level(x, z) } else { None },
        1.0,
        0.5,
    );
    assert_eq!(single.texels.len(), 1);
    let before = single.halves.clone();
    denoise(&mut single).unwrap();
    assert_eq!(before, single.halves);

    // All texels at one point in space.
    let mut collapsed = made_up(|_, _| level(0.0, 0.0), 1.0, 0.5);
    denoise(&mut collapsed).unwrap();

    let changes: [fn(&mut TracedRegion); 4] = [
        |traced| traced.valid.truncate(1),
        |traced| traced.halves[1].clear(),
        |traced| traced.region.size[0] = WIDTH - 1,
        |traced| traced.region.size[1] = 2049,
    ];
    for change in changes {
        let mut broken = made_up(level, 1.0, 0.5);
        change(&mut broken);
        let before = broken.halves.clone();
        assert!(matches!(
            denoise(&mut broken),
            Err(LightmapError::Internal(_))
        ));
        assert_eq!(before, broken.halves);
    }
}
