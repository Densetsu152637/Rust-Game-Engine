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
//! Two texels **exchange** light: what one gains, the other loses. So the filter adds no light and takes
//! none away; the mean of a region changes only by rounding, also where few paths find a lamp and a
//! few bright texels hold most of the light. The result lies between the lowest and the highest
//! light that the filter reads.
//!
//! # What it does not mix
//!
//! - **Regions.** One call sees one region.
//! - **Texels inside solids.** They are neither read nor changed. If a region has no other texels,
//!   nothing changes.
//! - **Charts, creases and gaps.** The surface must continue between the two texels directly
//!   (`Surface::continues`) and from texel to texel on the way between them (`Surface::tap`). This
//!   stops at a crease of more than 18 degrees, at a ledge, where charts touch in the UV plane but not
//!   in space, and at uncovered texels and those inside solids. So no tap jumps over the foot of a
//!   wall, even if the floor goes around it through a door.
//! - **Edges in the light**, like the foot of a thin wall that stands on a floor of one piece, or a
//!   contact shadow. The two half-sample buffers tell how strong the noise is. Two texels exchange
//!   light only as far as noise explains their difference, in these two (`OWN_LIMIT`) and on
//!   average over the 3 x 3 such differences around (`PATCH_LIMIT`). The noise of a texel is that of
//!   its calmest side (`variances`), so the noise of a bright side does not count on the dark one.
//!   A black side beside a straight wall stays black, unless there is light behind it as well, less
//!   than about 16 texels away.
//!
//! # What is lost
//!
//! The numbers are from trials with a model of the filter outside this crate.
//!
//! - Detail that is weak against the noise. A dark line, 3 texels wide and 40% deep, kept all of its
//!   depth with noise of 2% and 5%, and 87% with 15%. So a contact shadow can get softer in a
//!   bake with few samples, and stays sharp with many.
//! - A narrow black strip between lit surfaces. If 5% of the paths on both sides find the light and a
//!   texel has 64 samples, 40% of that light gets into a strip of 1 texel, 8% into one of 2 texels and
//!   0.6% into one of 3.
//! - Some of the effect at edges. Next to one, at the rim of a chart and on a chart of a few texels
//!   there are fewer taps, so more noise remains. A slope of the light that is weak against the noise
//!   gets flatter there.
//! - Much of the effect where very few paths find the light, because most texels are black there, as
//!   behind a wall. With 64 samples, 0.3 of the noise remains if 2% of the paths find it, 0.5 with
//!   1%, 0.7 with 0.5% and 0.9 with 0.2%. With 256 samples, 0.5 remains with 0.2%.
//!
//! Without noise, the light passes through unchanged.
//!
//! # Repeatable and bounded
//!
//! The filter runs on the calling thread and uses only `+ - * /`, `sqrt`, comparisons and rounding,
//! which IEEE 754 fixes to the bit. It looks up fewer than 2000 neighbours per texel in total, and
//! holds about 60 bytes per texel of the region while it runs.
use crate::atlas::geometry::{MAX_EDGE, Vector, dot, sub};
use crate::error::{LightmapError, Result};
use crate::output::Region;
use crate::texels::Texel;

/// Passes of the filter; the taps of pass `n`, counted from 0, are `2^n` texels apart.
const PASSES: u32 = 3;
/// Parts of the variances of a pass between which the filter can stop. All of them together take about
/// as long as this many pairs of taps.
const VARIANCE_PARTS: usize = 12;
/// The B3 spline along one axis, from the middle outwards.
const KERNEL: [f64; 3] = [3.0 / 8.0, 1.0 / 4.0, 1.0 / 16.0];
/// Least cosine between the normals of texels that are mixed: 18 degrees.
const LEAST_COSINE: f64 = 0.95;
/// Most squared sine between the way to another texel and the surface: 18 degrees too.
const MOST_SLOPE2: f64 = 0.1;
/// Most distance in space, as a multiple of the usual distance of texels so far apart in the map.
const MOST_STRETCH: f64 = 2.0;
/// Squared difference of two texels, over its variance, from which on they exchange nothing. Noise
/// alone seldom gets there, although the variance is the least of several estimates.
const OWN_LIMIT: f64 = 40.0;
/// The same for the mean over the differences around, which noise alone brings to 2 or 3.
const PATCH_LIMIT: f64 = 16.0;
/// The mean up to which the exchange counts in full.
const PATCH_NOISE: f64 = 4.0;
/// Stands for a difference without any noise to explain it. Finite, so that means stay finite.
const NOT_NOISE: f64 = 1.0e6;
/// Marks a texel without a tap in the buffer of differences.
const NO_TAP: f32 = -1.0;
/// Marks a place without a valid texel, and a texel without a tap.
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
    denoise_in_steps(region, || Ok(()))
}

/// How often [`denoise_in_steps`] calls `step`: for each pass, after each part of the variances and
/// after each of the 12 pairs of opposite taps.
pub(crate) const STEPS: u64 = PASSES as u64 * (VARIANCE_PARTS as u64 + 12);

/// Like [`denoise`], and calls `step` after each of [`STEPS`] parts of the work, which take about the
/// same time. An error of `step` ends the filter; the light of `region` is then of no use.
pub(crate) fn denoise_in_steps(
    region: &mut TracedRegion,
    mut step: impl FnMut() -> Result<()>,
) -> Result<()> {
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
        smooth(&surface, &mut region.halves, 1 << pass, &mut step)?;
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
    /// Whether the surface goes on from each texel to the next one in its row, and in its column.
    links: Vec<[bool; 2]>,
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
            links: Vec::new(),
        };
        surface.steps = [surface.usual_step([1, 0]), surface.usual_step([0, 1])];
        surface.links = surface.find_links();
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

    fn find_links(&self) -> Vec<[bool; 2]> {
        let mut links = vec![[false; 2]; self.texels.len()];
        for index in self.valid() {
            links[index] = [[1, 0], [0, 1]].map(|offset| {
                self.at(index, offset)
                    .is_some_and(|next| self.continues(index, next, offset))
            });
        }
        links
    }

    /// The next texel in a row or column, if the surface goes on to it.
    fn neighbour(&self, from: usize, offset: [i32; 2]) -> Option<usize> {
        let next = self.at(from, offset)?;
        let [columns, rows] = offset;
        let first = if columns + rows > 0 { from } else { next };
        self.links[first][usize::from(columns == 0)].then_some(next)
    }

    /// The same for one of the 8 texels around. The way to a diagonal one leads over one of the two
    /// texels beside it, so it does not slip through a wall that runs along the other diagonal.
    fn step(&self, from: usize, [columns, rows]: [i32; 2]) -> Option<usize> {
        if columns == 0 || rows == 0 {
            return self.neighbour(from, [columns, rows]);
        }
        let over = |first, second| self.neighbour(self.neighbour(from, first)?, second);
        over([columns, 0], [0, rows]).or_else(|| over([0, rows], [columns, 0]))
    }

    /// The texel `offset` away, if the surface goes on to it, both directly and at each texel of the
    /// straight way there. The texel itself for no offset.
    fn tap(&self, index: usize, offset: [i32; 2]) -> Option<usize> {
        let [columns, rows] = offset;
        let count = columns.abs().max(rows.abs());
        let (mut last, mut at) = (index, [0, 0]);
        for step in 1..=count {
            // The place on the way, rounded to a texel.
            let next = offset.map(|way| (2 * step * way + count).div_euclid(2 * count));
            last = self.step(last, [next[0] - at[0], next[1] - at[1]])?;
            at = next;
        }
        (count == 0 || self.continues(index, last, offset)).then_some(last)
    }
}

/// One pass of the filter, with taps `spacing` texels apart.
fn smooth(
    surface: &Surface<'_>,
    halves: &mut [Vec<[f32; 3]>; 2],
    spacing: i32,
    step: &mut impl FnMut() -> Result<()>,
) -> Result<()> {
    let variances = variances(surface, halves, spacing, step)?;
    let mut result = halves.clone();
    // One of each two opposite taps, below or in the same row to the right. The other end of the
    // exchange has the opposite one.
    for row in 0..=2_i32 {
        for column in -2..=2_i32 {
            if row == 0 && column <= 0 {
                continue;
            }
            let offset = [column * spacing, row * spacing];
            let kernel = kernel(column, row);
            let mut taps = vec![NONE; surface.texels.len()];
            for index in surface.valid() {
                // The numbers of all valid texels fit, as `Surface::new` has checked.
                taps[index] = surface.tap(index, offset).map_or(NONE, |tap| tap as u32);
            }
            let differences = differences(halves, &variances, &taps);
            for (index, &tap) in taps.iter().enumerate() {
                if tap == NONE {
                    continue;
                }
                let tap = tap as usize;
                let weight = kernel * noise_share(surface, &differences, index);
                if weight <= 0.0 {
                    continue;
                }
                // The same weight for both, so no light is added or lost.
                for (result, light) in result.iter_mut().zip(&*halves) {
                    move_towards(&mut result[index], light[index], light[tap], weight);
                    move_towards(&mut result[tap], light[tap], light[index], weight);
                }
            }
            step()?;
        }
    }
    *halves = result;
    Ok(())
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
/// little. So this is a mean over taps of the pass. It is taken over each of the four quadrants of
/// 3 x 3 taps that have the texel in their corner, and the least one counts: whichever way an edge
/// runs past the texel, one quadrant lies on its own side. So a black texel beside a lit one has the
/// variance 0.
fn variances(
    surface: &Surface<'_>,
    [one, other]: &[Vec<[f32; 3]>; 2],
    spacing: i32,
    step: &mut impl FnMut() -> Result<()>,
) -> Result<Vec<[f64; 3]>> {
    let variance = |index: usize| {
        let mut sums = [[0.0; 3]; 4];
        let mut counts = [0.0; 4];
        for row in -2..=2_i32 {
            for column in -2..=2_i32 {
                let Some(tap) = surface.tap(index, [column * spacing, row * spacing]) else {
                    continue;
                };
                let squares = [0, 1, 2].map(|channel| {
                    let half =
                        (f64::from(one[tap][channel]) - f64::from(other[tap][channel])) / 2.0;
                    half * half
                });
                let quadrants = [[1, 1], [-1, 1], [1, -1], [-1, -1]];
                for (quadrant, [across, down]) in quadrants.into_iter().enumerate() {
                    if column * across < 0 || row * down < 0 {
                        continue;
                    }
                    counts[quadrant] += 1.0;
                    for (sum, square) in sums[quadrant].iter_mut().zip(squares) {
                        *sum += square;
                    }
                }
            }
        }
        // Each quadrant has at least the texel itself.
        [0, 1, 2].map(|channel| {
            let means = sums
                .iter()
                .zip(counts)
                .map(|(sum, count)| sum[channel] / count);
            means.fold(f64::INFINITY, f64::min)
        })
    };
    let count = surface.texels.len();
    let mut variances = Vec::with_capacity(count);
    for part in 1..=VARIANCE_PARTS {
        variances.extend((variances.len()..count * part / VARIANCE_PARTS).map(variance));
        step()?;
    }
    Ok(variances)
}

/// For each texel, how far its tap is from it: the squared difference over the variance that noise
/// gives this difference, of the channel where this is largest. `NO_TAP` without a tap.
///
/// The less noisy of the two texels sets the variance. So the strong noise of a bright side does not
/// excuse a difference from the dark side of a wall.
fn differences(
    [one, other]: &[Vec<[f32; 3]>; 2],
    variances: &[[f64; 3]],
    taps: &[u32],
) -> Vec<f32> {
    let light = |index: usize, channel: usize| {
        (f64::from(one[index][channel]) + f64::from(other[index][channel])) / 2.0
    };
    let difference = |(index, &tap): (usize, &u32)| {
        if tap == NONE {
            return NO_TAP;
        }
        let tap = tap as usize;
        let of_channel = |channel: usize| {
            let difference = light(tap, channel) - light(index, channel);
            if difference == 0.0 {
                return 0.0;
            }
            // The variance of the difference, if both have the lower one.
            let variance = 2.0 * variances[index][channel].min(variances[tap][channel]);
            (difference * difference / variance).min(NOT_NOISE)
        };
        of_channel(0).max(of_channel(1)).max(of_channel(2)) as f32
    };
    taps.iter().enumerate().map(difference).collect()
}

/// How far noise explains what `differences` holds for a texel and those around it: 1 if it does,
/// 0 if there is an edge or no tap.
fn noise_share(surface: &Surface<'_>, differences: &[f32], index: usize) -> f64 {
    let own = f64::from(differences[index]);
    if !(0.0..OWN_LIMIT).contains(&own) {
        return 0.0;
    }
    // The texel itself is among them, so the count is never 0.
    let (mut sum, mut count) = (0.0, 0.0);
    for row in -1..=1 {
        for column in -1..=1 {
            let near = surface.tap(index, [column, row]);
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
