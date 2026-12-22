//! The denoiser: an edge-avoiding a-trous filter over the texels of one region.
//!
//! # The filter
//!
//! Each of the three passes averages a texel with the 5 x 5 texels around it, weighted by a B3 spline.
//! The distance between these taps is 1 texel, then 2, then 4. Together the passes act like a
//! Gaussian with a standard deviation of 4.6 texels that ends 14 texels away. White noise leaves
//! mottling at every scale; this removes the blobs of up to about ten texels, which are the ones
//! that stand out in a room, and a further pass gained nothing in trials.
//!
//! Taps come in **pairs** on opposite sides of the texel, and a pair counts as the mean of its two
//! ends. So a light that changes evenly across the surface stays as it is, however steep the change.
//! At the rim of a chart one end can be missing, and the other then counts alone.
//!
//! # What it does not mix
//!
//! - **Regions.** One call sees one region.
//! - **Texels inside solids.** They are neither read nor changed. If a region has no other texels,
//!   nothing changes.
//! - **Charts and creases.** The texels are first sorted into sheets: neighbours belong to one sheet
//!   if the surface continues from one to the other (`Surface::continues`). A tap must lie in the
//!   sheet of its texel, and the surface must continue between the two directly as well. This stops
//!   at a crease of more than 18 degrees, at a ledge, at an uncovered texel and where charts touch in
//!   the UV plane but not in space.
//! - **Edges in the light**, like the foot of a wall that stands on a floor of one piece, or a contact
//!   shadow. The two half-sample buffers tell how strong the noise is. A pair is used only as far as
//!   noise explains its difference from the texel, in the texel itself (`OWN_LIMIT`) and on
//!   average over the 3 x 3 texels around it (`PATCH_LIMIT`).
//!
//! # What is lost
//!
//! - Detail that is weak against the noise. In trials with a dark line, 3 texels wide and 40% deep,
//!   all of its depth stayed with noise of 2%, 94% with 5% and 78% with 15%. So a contact shadow can
//!   get softer in a bake with few samples, and stays sharp with many.
//! - Some of the effect at edges. Next to one, at the rim of a chart and on a chart of a few texels
//!   there are fewer taps, so more noise remains. Single bright texels, from a small lamp that few
//!   paths find, stay in part.
//! - A clean cut where the light on the bright side of a wall is as faint as its noise. There, a
//!   trace of it can pass at few samples.
//!
//! Without noise, the light passes through unchanged.
//!
//! The filter does not add light: the result lies between the lowest and the highest light that it
//! reads. The mean of a region is not kept exactly, because an edge can stop a tap in one direction
//! only.
//!
//! # Repeatable and bounded
//!
//! The filter runs on the calling thread and uses only `+ - * /`, `sqrt`, comparisons and rounding,
//! which IEEE 754 fixes to the bit. It looks up fewer than 600 neighbours per texel in total, and holds
//! about 60 bytes per texel of the region while it runs.
use crate::atlas::geometry::{MAX_EDGE, Vector, dot, sub};
use crate::error::{LightmapError, Result};
use crate::output::Region;
use crate::texels::Texel;

/// Passes of the filter; the taps of pass `n`, counted from 0, are `2^n` texels apart.
const PASSES: u32 = 3;
/// The B3 spline along one axis, from the middle outwards.
const KERNEL: [f64; 3] = [3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0];
/// Least cosine between the normals of texels that are mixed: 18 degrees.
const LEAST_COSINE: f64 = 0.95;
/// Most squared sine between the way to another texel and the surface: 18 degrees too.
const MOST_SLOPE2: f64 = 0.1;
/// Most distance in space, as a multiple of the usual distance of texels so far apart in the map.
const MOST_STRETCH: f64 = 2.0;
/// Squared difference of a pair, over its variance, from which on the pair is not used.
const OWN_LIMIT: f64 = 25.0;
/// The same for the mean over the texels around, which noise alone brings to 1 or 2.
const PATCH_LIMIT: f64 = 8.0;
/// The mean up to which the pair counts in full.
const PATCH_NOISE: f64 = 2.0;
/// Stands for a difference without any noise to explain it. Finite, so that means stay finite.
const NOT_NOISE: f64 = 1.0e6;
/// Marks a texel without a pair in the buffer of differences.
const NO_PAIR: f32 = -1.0;
/// Marks a place without a valid texel.
const NONE: u32 = u32::MAX;

/// The traced light of one region, before the filters.
#[doc(hidden)]
pub struct TracedRegion {
    /// Where the region lies.
    pub region: Region,
    /// Its covered texels.
    pub texels: Vec<Texel>,
    /// One value per texel, each from half the samples.
    pub halves: [Vec<[f32; 3]>; 2],
    /// One flag per texel; false for a texel inside a solid mesh.
    pub valid: Vec<bool>,
}

/// Removes noise from both halves of `region`. The module documentation says how, and what is lost.
///
/// Both halves go through the same filter, so their difference still measures the noise. Finite
/// light that is not negative stays so.
///
/// # Errors
/// Returns [`LightmapError::Internal`], and changes nothing, if the lists of `region` differ in
/// length, a texel lies outside the region or an edge of the region is above 2048 texels.
#[doc(hidden)]
pub fn denoise(region: &mut TracedRegion) -> Result<()> {
    let count = region.texels.len();
    let [one, other] = &region.halves;
    if [one.len(), other.len(), region.valid.len()] != [count; 3] {
        return Err(LightmapError::Internal(
            "the light of a region does not match its texels",
        ));
    }
    let surface = Surface::new(&region.region, &region.texels, &region.valid).ok_or(
        LightmapError::Internal("the texels of a region do not lie in it"),
    )?;
    for pass in 0..PASSES {
        smooth(&surface, &mut region.halves, 1 << pass);
    }
    Ok(())
}

/// The valid texels of a region and how they hang together.
struct Surface<'a> {
    texels: &'a [Texel],
    /// Columns and rows of the region.
    size: [u32; 2],
    /// The number of the valid texel at each place, row by row, or `NONE`.
    grid: Vec<u32>,
    /// The usual distance in space between neighbours along a row and along a column.
    steps: [f64; 2],
    /// The sheet of each texel; `NONE` for one that is not valid.
    sheets: Vec<u32>,
}

impl<'a> Surface<'a> {
    /// `None` if a texel lies outside the region or the region is too large.
    fn new(region: &Region, texels: &'a [Texel], valid: &[bool]) -> Option<Self> {
        let [width, height] = region.size;
        if width.max(height) > MAX_EDGE {
            return None;
        }
        let mut grid = vec![NONE; width as usize * height as usize];
        for (index, (texel, valid)) in texels.iter().zip(valid).enumerate() {
            let [column, row] = texel.at;
            if column >= width || row >= height {
                return None;
            }
            if *valid {
                grid[(row * width + column) as usize] = u32::try_from(index).ok()?;
            }
        }
        let mut surface = Self {
            texels,
            size: region.size,
            grid,
            steps: [0.0; 2],
            sheets: Vec::new(),
        };
        surface.steps = [surface.usual_step([1, 0]), surface.usual_step([0, 1])];
        surface.sheets = surface.find_sheets();
        Some(surface)
    }

    /// The numbers of the valid texels, row by row.
    fn valid(&self) -> impl Iterator<Item = usize> {
        let numbers = self.grid.iter().filter(|number| **number != NONE);
        numbers.map(|number| *number as usize)
    }

    /// The valid texel `offset` columns and rows away from a texel.
    fn at(&self, index: usize, offset: [i32; 2]) -> Option<usize> {
        let [column, row] = self.texels[index].at;
        let column = column.checked_add_signed(offset[0])?;
        let row = row.checked_add_signed(offset[1])?;
        if column >= self.size[0] || row >= self.size[1] {
            return None;
        }
        let number = self.grid[(row * self.size[0] + column) as usize];
        (number != NONE).then_some(number as usize)
    }

    /// The median distance in space between the valid texels that lie `offset` apart; 0 without any.
    fn usual_step(&self, offset: [i32; 2]) -> f64 {
        let mut steps: Vec<f64> = self
            .valid()
            .filter_map(|index| {
                let way = self.way(index, self.at(index, offset)?);
                Some(dot(way, way).sqrt())
            })
            .collect();
        if steps.is_empty() {
            return 0.0;
        }
        let middle = steps.len() / 2;
        *steps.select_nth_unstable_by(middle, f64::total_cmp).1
    }

    /// The way in space from one texel to another.
    fn way(&self, from: usize, to: usize) -> Vector {
        let [from, to] = [from, to].map(|index| vector(self.texels[index].position));
        sub(to, from)
    }

    /// Whether the surface goes on from one texel to another that lies `offset` away in the map: both
    /// face the same way, and unless one triangle covers both, they are about as far apart in space as
    /// in the map and neither lies above the other. The answer is the same in both directions.
    fn continues(&self, from: usize, to: usize, offset: [i32; 2]) -> bool {
        let [a, b] = [from, to].map(|index| &self.texels[index]);
        if dot(vector(a.normal), vector(b.normal)) < LEAST_COSINE {
            return false;
        }
        if a.triangle == b.triangle {
            return true;
        }
        let way = self.way(from, to);
        let distance2 = dot(way, way);
        let [columns, rows] = offset.map(|texels| f64::from(texels.abs()));
        let reach = MOST_STRETCH * (columns * self.steps[0] + rows * self.steps[1]);
        let level = |texel: &Texel| {
            let height = dot(vector(texel.face_normal), way);
            height * height <= MOST_SLOPE2 * distance2
        };
        distance2 <= reach * reach && level(a) && level(b)
    }

    /// Numbers the connected pieces of the surface.
    fn find_sheets(&self) -> Vec<u32> {
        let mut sheets = vec![NONE; self.texels.len()];
        let mut open = Vec::new();
        let mut count = 0;
        for first in self.valid() {
            if sheets[first] != NONE {
                continue;
            }
            sheets[first] = count;
            open.push(first);
            while let Some(index) = open.pop() {
                for offset in [[1, 0], [-1, 0], [0, 1], [0, -1]] {
                    let Some(next) = self.at(index, offset) else {
                        continue;
                    };
                    if sheets[next] == NONE && self.continues(index, next, offset) {
                        sheets[next] = count;
                        open.push(next);
                    }
                }
            }
            count += 1;
        }
        sheets
    }

    /// The texel `offset` away, if it is valid and in the same sheet.
    fn in_sheet(&self, index: usize, offset: [i32; 2]) -> Option<usize> {
        let other = self.at(index, offset)?;
        (self.sheets[index] == self.sheets[other]).then_some(other)
    }

    /// The texels `offset` away on both sides, where the light may come from there.
    fn pair(&self, index: usize, [columns, rows]: [i32; 2]) -> [Option<usize>; 2] {
        [[columns, rows], [-columns, -rows]].map(|offset| {
            let other = self.in_sheet(index, offset)?;
            self.continues(index, other, offset).then_some(other)
        })
    }
}

/// One pass of the filter, with taps `spacing` texels apart.
fn smooth(surface: &Surface<'_>, halves: &mut [Vec<[f32; 3]>; 2], spacing: i32) {
    let variances = variances(surface, halves, spacing);
    let mut result = halves.clone();
    // One of each two opposite taps: below, or in the same row to the right.
    for row in 0..=2_i32 {
        for column in -2..=2_i32 {
            if row == 0 && column <= 0 {
                continue;
            }
            let offset = [column * spacing, row * spacing];
            let kernel = kernel(column, row);
            let differences = differences(surface, halves, &variances, offset);
            for index in surface.valid() {
                let weight = kernel * noise_share(surface, &differences, index);
                if weight <= 0.0 {
                    continue;
                }
                for tap in surface.pair(index, offset).into_iter().flatten() {
                    for (result, light) in result.iter_mut().zip(&*halves) {
                        move_towards(&mut result[index], light[index], light[tap], weight);
                    }
                }
            }
        }
    }
    *halves = result;
}

/// Adds `weight` of the way from the light `from` to the light `to`. The weights of all taps of a
/// texel add up to less than 1, so the sum stays between the lights that take part.
fn move_towards(result: &mut [f32; 3], from: [f32; 3], to: [f32; 3], weight: f64) {
    for (result, (from, to)) in result.iter_mut().zip(from.into_iter().zip(to)) {
        *result = (f64::from(*result) + weight * (f64::from(to) - f64::from(from))) as f32;
    }
}

fn kernel(column: i32, row: i32) -> f64 {
    KERNEL[column.unsigned_abs() as usize] * KERNEL[row.unsigned_abs() as usize]
}

/// The variance of the mean of both halves, for each texel and channel.
///
/// The square of half the difference of the halves has this expected value, but a single one says
/// little. So this is its mean over the taps of the pass within the sheet.
fn variances(
    surface: &Surface<'_>,
    [one, other]: &[Vec<[f32; 3]>; 2],
    spacing: i32,
) -> Vec<[f64; 3]> {
    let variance = |index: usize| {
        let (mut sum, mut total) = ([0.0; 3], 0.0);
        for row in -2..=2_i32 {
            for column in -2..=2_i32 {
                let offset = [column * spacing, row * spacing];
                let Some(tap) = surface.in_sheet(index, offset) else {
                    continue;
                };
                let weight = kernel(column, row);
                total += weight;
                for (channel, sum) in sum.iter_mut().enumerate() {
                    let half =
                        (f64::from(one[tap][channel]) - f64::from(other[tap][channel])) / 2.0;
                    *sum += weight * half * half;
                }
            }
        }
        // A texel that is not valid has no taps.
        if total > 0.0 {
            sum.map(|sum| sum / total)
        } else {
            sum
        }
    };
    (0..surface.texels.len()).map(variance).collect()
}

/// For each texel, how far the pair `offset` away is from it: the squared difference over the
/// variance that noise gives this difference, of the channel where this is largest. `NO_PAIR`
/// without a tap.
///
/// The least noisy of the texels sets the variance. So the strong noise of a bright side does not
/// excuse a difference from the dark side of a wall.
fn differences(
    surface: &Surface<'_>,
    [one, other]: &[Vec<[f32; 3]>; 2],
    variances: &[[f64; 3]],
    offset: [i32; 2],
) -> Vec<f32> {
    let light = |index: usize, channel: usize| {
        (f64::from(one[index][channel]) + f64::from(other[index][channel])) / 2.0
    };
    let difference = |index: usize| {
        let pair = surface.pair(index, offset);
        let count = pair.iter().flatten().count();
        if count == 0 {
            return NO_PAIR;
        }
        let share = 1.0 / count as f64;
        let of_channel = |channel: usize| {
            let (mut mean, mut least) = (0.0, variances[index][channel]);
            for &tap in pair.iter().flatten() {
                mean += share * light(tap, channel);
                least = least.min(variances[tap][channel]);
            }
            // The variance of the difference, if all of them have the least one.
            let variance = least * (1.0 + share);
            let difference = mean - light(index, channel);
            if difference == 0.0 {
                0.0
            } else {
                (difference * difference / variance).min(NOT_NOISE)
            }
        };
        of_channel(0).max(of_channel(1)).max(of_channel(2)) as f32
    };
    (0..surface.texels.len()).map(difference).collect()
}

/// How far noise explains what `differences` holds for a texel and those around it: 1 if it does,
/// 0 if there is an edge or no pair.
fn noise_share(surface: &Surface<'_>, differences: &[f32], index: usize) -> f64 {
    let own = f64::from(differences[index]);
    if !(0.0..OWN_LIMIT).contains(&own) {
        return 0.0;
    }
    // The texel itself is among them, so the count is never 0.
    let (mut sum, mut count) = (0.0, 0.0);
    for row in -1..=1 {
        for column in -1..=1 {
            let near = surface.in_sheet(index, [column, row]);
            if let Some(near) = near.filter(|&near| differences[near] >= 0.0) {
                sum += f64::from(differences[near]);
                count += 1.0;
            }
        }
    }
    let patch = (PATCH_LIMIT - sum / count) / (PATCH_LIMIT - PATCH_NOISE);
    (1.0 - own / OWN_LIMIT) * patch.clamp(0.0, 1.0)
}

fn vector(vector: glam::Vec3) -> Vector {
    vector.to_array().map(f64::from)
}
