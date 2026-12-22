//! Exact area and perimeter of the footprint union, and the enclosed air.

use super::{P2, ProxyAir, cross2, signed_area, sub2};
use crate::{Proxy2DSettings, ProxyPlane};

/// Sutherland-Hodgman clip of a CCW convex polygon to an axis-aligned rectangle.
fn clip_to_rect(poly: &[P2], min: P2, max: P2) -> Vec<P2> {
    let mut out = poly.to_vec();
    for (axis, bound, keep_below) in [
        (0, min[0], false),
        (0, max[0], true),
        (1, min[1], false),
        (1, max[1], true),
    ] {
        let inside = |p: &P2| {
            if keep_below {
                p[axis] <= bound
            } else {
                p[axis] >= bound
            }
        };
        let input = std::mem::take(&mut out);
        for i in 0..input.len() {
            let (a, b) = (input[i], input[(i + 1) % input.len()]);
            let (ia, ib) = (inside(&a), inside(&b));
            if ia {
                out.push(a);
            }
            if ia != ib {
                let t = (bound - a[axis]) / (b[axis] - a[axis]);
                out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
            }
        }
        if out.is_empty() {
            break;
        }
    }
    out
}

/// Area and perimeter of the union of CCW convex polygons, plus the union boundary
/// length on each rectangle edge (bottom, right, top, left). Coincident
/// same-direction edges count once (for the lower index) and facing edges are
/// interior, so abutting and overlapping footprints are handled exactly.
fn union_boundary(polys: &[Vec<P2>], (min, max): (P2, P2)) -> (f64, f64, [f64; 4]) {
    let scale = polys
        .iter()
        .flatten()
        .fold(1.0f64, |m, p| m.max(p[0].abs()).max(p[1].abs()));
    let eps = 1e-9 * scale;
    let mut area2 = 0.0;
    let mut perimeter = 0.0;
    let mut on_rect = [0.0f64; 4];
    for (i, poly) in polys.iter().enumerate() {
        for k in 0..poly.len() {
            let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
            let e = sub2(b, a);
            let len = (e[0] * e[0] + e[1] * e[1]).sqrt();
            if len <= eps {
                continue;
            }
            let mut covered: Vec<(f64, f64)> = Vec::new();
            for (j, other) in polys.iter().enumerate() {
                if j == i {
                    continue;
                }
                let (mut t0, mut t1) = (0.0f64, 1.0f64);
                let mut empty = false;
                for m in 0..other.len() {
                    let (q0, q1) = (other[m], other[(m + 1) % other.len()]);
                    let d = sub2(q1, q0);
                    let dl = (d[0] * d[0] + d[1] * d[1]).sqrt();
                    if dl <= eps {
                        continue;
                    }
                    // Outward unit normal of a CCW edge.
                    let n = [d[1] / dl, -d[0] / dl];
                    let fa = n[0] * (a[0] - q0[0]) + n[1] * (a[1] - q0[1]);
                    let fe = n[0] * e[0] + n[1] * e[1];
                    if fe.abs() <= 1e-9 * len {
                        if fa.abs() <= 10.0 * eps {
                            // On this edge's line: a same-direction edge is a shared
                            // outer boundary kept by the lower index; an opposite one
                            // is interior.
                            let same = e[0] * d[0] + e[1] * d[1] > 0.0;
                            if same && i < j {
                                empty = true;
                                break;
                            }
                        } else if fa > 0.0 {
                            empty = true;
                            break;
                        }
                        continue;
                    }
                    let t = -fa / fe;
                    if fe > 0.0 {
                        t1 = t1.min(t);
                    } else {
                        t0 = t0.max(t);
                    }
                }
                if !empty && t1 > t0 {
                    covered.push((t0, t1));
                }
            }
            covered.sort_by(|x, y| x.0.total_cmp(&y.0));
            let mut pieces: Vec<(f64, f64)> = Vec::new();
            let mut cursor = 0.0f64;
            for (s0, s1) in covered {
                if s0 > cursor {
                    pieces.push((cursor, s0));
                }
                cursor = cursor.max(s1);
            }
            if cursor < 1.0 {
                pieces.push((cursor, 1.0));
            }
            for (s0, s1) in pieces {
                let p0 = [a[0] + s0 * e[0], a[1] + s0 * e[1]];
                let p1 = [a[0] + s1 * e[0], a[1] + s1 * e[1]];
                let l = (s1 - s0) * len;
                if l <= eps {
                    continue;
                }
                area2 += cross2(p0, p1);
                perimeter += l;
                let on = |v: f64, at: f64| (v - at).abs() <= 10.0 * eps;
                if on(p0[1], min[1]) && on(p1[1], min[1]) {
                    on_rect[0] += l;
                } else if on(p0[0], max[0]) && on(p1[0], max[0]) {
                    on_rect[1] += l;
                } else if on(p0[1], max[1]) && on(p1[1], max[1]) {
                    on_rect[2] += l;
                } else if on(p0[0], min[0]) && on(p1[0], min[0]) {
                    on_rect[3] += l;
                }
            }
        }
    }
    (area2 * 0.5, perimeter, on_rect)
}

/// Exact air volume and boundary areas: the enclosure rectangle minus the union of
/// the footprints (clipped to it), extruded over the depth or wall height.
pub(super) fn proxy_air(
    outlines: &[Vec<P2>],
    (min, max): (P2, P2),
    st: &Proxy2DSettings,
) -> ProxyAir {
    let clipped: Vec<Vec<P2>> = outlines
        .iter()
        .map(|p| clip_to_rect(p, min, max))
        .filter(|p| p.len() >= 3 && signed_area(p) > 0.0)
        .collect();
    let (union_area, union_perimeter, on_rect) = union_boundary(&clipped, (min, max));
    let edge = [
        max[0] - min[0],
        max[1] - min[1],
        max[0] - min[0],
        max[1] - min[1],
    ];
    let air_area = (edge[0] * edge[1] - union_area).max(0.0);
    let uncovered: Vec<f64> = (0..4).map(|k| (edge[k] - on_rect[k]).max(0.0)).collect();
    let air_perimeter =
        edge.iter().sum::<f64>() + union_perimeter - 2.0 * on_rect.iter().sum::<f64>();
    let top_open = !st.ceiling || st.open_sky;
    let (volume, surface, open) = match st.plane {
        ProxyPlane::SideView => {
            let d = f64::from(st.depth_m);
            let mut open_len = 0.0;
            if !st.floor {
                open_len += uncovered[0];
            }
            if top_open {
                open_len += uncovered[2];
            }
            let mut surface = (air_perimeter - open_len) * d;
            let mut open = open_len * d;
            if st.enclose_depth {
                surface += 2.0 * air_area;
            } else {
                open += 2.0 * air_area;
            }
            (air_area * d, surface, open)
        }
        ProxyPlane::TopDown => {
            let h = f64::from(st.wall_height_m);
            let mut surface = air_perimeter * h;
            let mut open = 0.0;
            for present in [st.floor, !top_open] {
                if present {
                    surface += air_area;
                } else {
                    open += air_area;
                }
            }
            (air_area * h, surface, open)
        }
    };
    ProxyAir {
        volume_m3: volume as f32,
        surface_m2: surface as f32,
        open_m2: open as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sq(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<P2> {
        vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1]]
    }

    #[test]
    fn union_of_abutting_and_overlapping_boxes_is_exact() {
        let polys = vec![
            sq(0.0, 0.0, 1.0, 1.0),
            sq(1.0, 0.0, 2.0, 1.0),
            sq(1.5, 0.0, 2.5, 1.0),
        ];
        let (area, perimeter, on) = union_boundary(&polys, ([0.0, 0.0], [3.0, 1.0]));
        assert!((area - 2.5).abs() < 1e-9, "area {area}");
        assert!((perimeter - 7.0).abs() < 1e-9, "perimeter {perimeter}");
        assert!((on[0] - 2.5).abs() < 1e-9 && (on[3] - 1.0).abs() < 1e-9);
        let twice = [sq(0.0, 0.0, 1.0, 1.0), sq(0.0, 0.0, 1.0, 1.0)];
        let (area, perimeter, _) = union_boundary(&twice, ([0.0, 0.0], [1.0, 1.0]));
        assert!((area - 1.0).abs() < 1e-9 && (perimeter - 4.0).abs() < 1e-9);
    }
}
