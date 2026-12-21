//! Exact CPU reference of the GPU pyramid and query kernels.

use crate::{HiZError, Result, VisibilityQuery, ensure, mip_dimensions};

/// One max-reduction from a `src` mip to its `dst` successor.
fn reduce_level(previous: &[f32], src: [u32; 2], dst: [u32; 2]) -> Vec<f32> {
    let mut next = vec![0.0f32; dst[0] as usize * dst[1] as usize];
    for y in 0..dst[1] {
        let y0 = y * src[1] / dst[1];
        let y1 = (y + 1) * src[1] / dst[1];
        for x in 0..dst[0] {
            let x0 = x * src[0] / dst[0];
            let x1 = (x + 1) * src[0] / dst[0];
            next[(y * dst[0] + x) as usize] = (y0..y1)
                .flat_map(|sy| (x0..x1).map(move |sx| (sy * src[0] + sx) as usize))
                .fold(0.0f32, |greatest, i| greatest.max(previous[i]));
        }
    }
    next
}

/// CPU reference used for exact footprint and visibility tests: every mip of
/// the pyramid for a row-major `size` depth image, base first. Depths outside
/// `0..=1` (including NaN) count as the far plane.
///
/// ```
/// use engine_render_hiz::reference_pyramid;
///
/// let levels = reference_pyramid([2, 1], &[0.25, 0.75])?;
/// assert_eq!(levels, [vec![0.25, 0.75], vec![0.75]]);
/// # Ok::<(), engine_render_hiz::HiZError>(())
/// ```
///
/// # Errors
///
/// The errors of [`mip_dimensions`], and [`HiZError::InvalidReference`] when
/// `depth` does not hold exactly `size[0] * size[1]` values.
pub fn reference_pyramid(size: [u32; 2], depth: &[f32]) -> Result<Vec<Vec<f32>>> {
    let dimensions = mip_dimensions(size)?;
    ensure(
        depth.len() == size[0] as usize * size[1] as usize,
        HiZError::InvalidReference("depth length differs from size"),
    )?;
    let mut levels: Vec<Vec<f32>> = Vec::with_capacity(dimensions.len());
    levels.push(
        depth
            .iter()
            .map(|&d| if (0.0..=1.0).contains(&d) { d } else { 1.0 })
            .collect(),
    );
    for (level, pair) in dimensions.windows(2).enumerate() {
        // `levels` holds mips 0..=level here, so the index is in bounds.
        let next = reduce_level(&levels[level], pair[0], pair[1]);
        levels.push(next);
    }
    Ok(levels)
}

/// CPU query reference. 1 means visible, 0 means safely occluded. Uncertain,
/// empty, out-of-bounds and non-finite queries are visible.
///
/// # Errors
///
/// The errors of [`mip_dimensions`], and [`HiZError::InvalidReference`] when
/// `levels` is not a pyramid of `size` (as [`reference_pyramid`] returns).
pub fn reference_visibility(
    size: [u32; 2],
    levels: &[Vec<f32>],
    query: VisibilityQuery,
) -> Result<u32> {
    let dimensions = mip_dimensions(size)?;
    ensure(
        levels.len() == dimensions.len()
            && levels
                .iter()
                .zip(&dimensions)
                .all(|(level, d)| level.len() == d[0] as usize * d[1] as usize),
        HiZError::InvalidReference("levels differ from the mip dimensions"),
    )?;
    let [rx0, ry0, rx1, ry1] = query.rect;
    if query.uncertain != 0
        || !(0.0..=1.0).contains(&query.nearest_depth)
        || rx0 < 0
        || ry0 < 0
        || rx0 >= rx1
        || ry0 >= ry1
        || rx1 as u32 > size[0]
        || ry1 as u32 > size[1]
    {
        return Ok(1);
    }
    let [mut x0, mut y0, mut x1, mut y1] = [rx0 as u32, ry0 as u32, rx1 as u32, ry1 as u32];
    let mut level = 0usize;
    while (x1 - x0 > 4 || y1 - y0 > 4) && level + 1 < dimensions.len() {
        let src = dimensions[level];
        let dst = dimensions[level + 1];
        x0 = ((x0 + 1) * dst[0]).div_ceil(src[0]) - 1;
        y0 = ((y0 + 1) * dst[1]).div_ceil(src[1]) - 1;
        x1 = (x1 * dst[0]).div_ceil(src[0]);
        y1 = (y1 * dst[1]).div_ceil(src[1]);
        level += 1;
    }
    let width = dimensions[level][0];
    let mut greatest = 0.0f32;
    for y in y0..y1 {
        for x in x0..x1 {
            greatest = greatest.max(levels[level][(y * width + x) as usize]);
        }
    }
    Ok(u32::from(query.nearest_depth <= greatest))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MAX_EDGE;

    #[test]
    fn odd_mips_cover_every_edge_and_match_reference() {
        for size in [[3, 5], [9, 7], [1, 17], [17, 1]] {
            let mut depth = vec![0.0; size[0] as usize * size[1] as usize];
            *depth.last_mut().unwrap() = 0.93;
            let levels = reference_pyramid(size, &depth).unwrap();
            assert_eq!(*levels.last().unwrap(), vec![0.93]);
            assert_eq!(levels.len(), mip_dimensions(size).unwrap().len());
        }
    }

    #[test]
    fn invalid_depth_and_uncertain_queries_remain_visible() {
        let levels = reference_pyramid([3, 5], &[f32::NAN; 15]).unwrap();
        assert!(levels.iter().all(|l| l.iter().all(|&x| x == 1.0)));
        for query in [
            VisibilityQuery::new([0, 0, 3, 5], 0.9, false),
            VisibilityQuery::new([0, 0, 3, 5], 0.9, true),
            VisibilityQuery::new([0, 0, 4, 5], 0.9, false),
            VisibilityQuery::new([1, 1, 1, 2], 0.9, false),
            VisibilityQuery::new([-1, 0, 1, 2], 0.9, false),
            VisibilityQuery::new([0, 0, 3, 5], f32::NAN, false),
        ] {
            assert_eq!(reference_visibility([3, 5], &levels, query).unwrap(), 1);
        }
    }

    #[test]
    fn query_never_culls_a_directly_visible_depth_sample() {
        for size in [[3, 5], [9, 7], [1, 17], [17, 1]] {
            for variant in 0..3 {
                let mut depth: Vec<f32> = (0..size[0] * size[1])
                    .map(|i| match variant {
                        0 => 0.2,
                        1 => (i * 37 % 97) as f32 / 100.0,
                        _ => 0.1,
                    })
                    .collect();
                if variant == 2 {
                    *depth.last_mut().unwrap() = 0.8;
                }
                let levels = reference_pyramid(size, &depth).unwrap();
                for y0 in 0..size[1] {
                    for x0 in 0..size[0] {
                        for y1 in y0 + 1..=size[1] {
                            for x1 in x0 + 1..=size[0] {
                                // This reads the original base depth directly,
                                // independent of the mip/query footprint mapping.
                                let mut exact_max = 0.0f32;
                                for y in y0..y1 {
                                    for x in x0..x1 {
                                        exact_max =
                                            exact_max.max(depth[(y * size[0] + x) as usize]);
                                    }
                                }
                                for nearest in [0.0, 0.2, 0.5, exact_max, 1.0] {
                                    let query = VisibilityQuery::new(
                                        [x0 as i32, y0 as i32, x1 as i32, y1 as i32],
                                        nearest,
                                        false,
                                    );
                                    if nearest <= exact_max {
                                        assert_eq!(
                                            reference_visibility(size, &levels, query).unwrap(),
                                            1,
                                            "size={size:?} variant={variant} rect={:?} nearest={nearest} exact_max={exact_max}",
                                            query.rect
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn allocation_limits_reject_invalid_extents() {
        assert!(matches!(
            mip_dimensions([0, 1]),
            Err(HiZError::InvalidSize([0, 1]))
        ));
        assert!(matches!(
            mip_dimensions([MAX_EDGE + 1, 1]),
            Err(HiZError::InvalidSize(_))
        ));
        assert!(mip_dimensions([MAX_EDGE, MAX_EDGE]).is_ok());
        assert!(matches!(
            reference_pyramid([3, 5], &[0.0; 14]),
            Err(HiZError::InvalidReference(_))
        ));
    }

    #[test]
    fn malformed_levels_are_rejected_instead_of_panicking() {
        let mut levels = reference_pyramid([3, 5], &[0.5; 15]).unwrap();
        levels[1].pop();
        let query = VisibilityQuery::new([0, 0, 3, 5], 0.4, false);
        assert!(matches!(
            reference_visibility([3, 5], &levels, query),
            Err(HiZError::InvalidReference(_))
        ));
        levels.pop();
        assert!(reference_visibility([3, 5], &levels, query).is_err());
    }
}
