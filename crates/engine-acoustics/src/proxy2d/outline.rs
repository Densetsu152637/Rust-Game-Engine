//! Footprint shapes as counter-clockwise convex outlines.

use super::{CAPSULE_ARC_SEGMENTS, CIRCLE_SEGMENTS, P2, cross2, proxy_err, signed_area, sub2};
use crate::world::limit;
use crate::{Footprint2D, Result};

fn finite(v: &[f32]) -> bool {
    v.iter().all(|x| x.is_finite())
}

/// Rotates local points by `rotation` and moves them to `center`.
fn place(pts: Vec<P2>, center: [f32; 2], rotation: f32) -> Vec<P2> {
    let (s, c) = f64::from(rotation).sin_cos();
    pts.into_iter()
        .map(|[x, y]| {
            [
                f64::from(center[0]) + c * x - s * y,
                f64::from(center[1]) + s * x + c * y,
            ]
        })
        .collect()
}

fn rect_points(center: [f32; 2], half_extents: [f32; 2], rotation: f32) -> Result<Vec<P2>> {
    if !finite(&[
        center[0],
        center[1],
        half_extents[0],
        half_extents[1],
        rotation,
    ]) || half_extents[0] <= 0.0
        || half_extents[1] <= 0.0
    {
        return Err(proxy_err(
            "rect needs finite values and positive half extents",
        ));
    }
    let (hx, hy) = (f64::from(half_extents[0]), f64::from(half_extents[1]));
    Ok(place(
        vec![[-hx, -hy], [hx, -hy], [hx, hy], [-hx, hy]],
        center,
        rotation,
    ))
}

fn circle_points(center: [f32; 2], radius: f32) -> Result<Vec<P2>> {
    if !finite(&[center[0], center[1], radius]) || radius <= 0.0 {
        return Err(proxy_err(
            "circle needs a finite centre and positive radius",
        ));
    }
    let r = f64::from(radius);
    let pts = (0..CIRCLE_SEGMENTS)
        .map(|i| {
            let a = std::f64::consts::TAU * i as f64 / CIRCLE_SEGMENTS as f64;
            [r * a.cos(), r * a.sin()]
        })
        .collect();
    Ok(place(pts, center, 0.0))
}

fn capsule_points(
    center: [f32; 2],
    half_height: f32,
    radius: f32,
    rotation: f32,
) -> Result<Vec<P2>> {
    if !finite(&[center[0], center[1], half_height, radius, rotation])
        || radius <= 0.0
        || half_height < 0.0
    {
        return Err(proxy_err(
            "capsule needs finite values, a positive radius and half_height >= 0",
        ));
    }
    let (r, h) = (f64::from(radius), f64::from(half_height));
    let mut pts = Vec::with_capacity(2 * CAPSULE_ARC_SEGMENTS + 2);
    for (cy, start) in [(h, 0.0), (-h, std::f64::consts::PI)] {
        for i in 0..=CAPSULE_ARC_SEGMENTS {
            if h == 0.0 && i == CAPSULE_ARC_SEGMENTS {
                continue; // Coincides with the other arc's first point.
            }
            let a = start + std::f64::consts::PI * i as f64 / CAPSULE_ARC_SEGMENTS as f64;
            pts.push([r * a.cos(), cy + r * a.sin()]);
        }
    }
    Ok(place(pts, center, rotation))
}

fn polygon_points(points: &[[f32; 2]], max_vertices: u32) -> Result<Vec<P2>> {
    if points.len() < 3 {
        return Err(proxy_err("polygon needs at least 3 points"));
    }
    if points.len() > max_vertices as usize {
        return Err(limit(format!(
            "polygon has more than {max_vertices} points"
        )));
    }
    if !points.iter().all(|p| finite(p)) {
        return Err(proxy_err("polygon points must be finite"));
    }
    Ok(points.iter().map(|p| p.map(f64::from)).collect())
}

/// Footprint outline in game units, counter-clockwise.
pub(super) fn outline(shape: &Footprint2D, max_vertices: u32) -> Result<Vec<P2>> {
    let mut pts = match *shape {
        Footprint2D::Rect {
            center,
            half_extents,
            rotation,
        } => rect_points(center, half_extents, rotation)?,
        Footprint2D::Circle { center, radius } => circle_points(center, radius)?,
        Footprint2D::Capsule {
            center,
            half_height,
            radius,
            rotation,
        } => capsule_points(center, half_height, radius, rotation)?,
        Footprint2D::Polygon { ref points } => polygon_points(points, max_vertices)?,
    };
    let scale = pts
        .iter()
        .fold(0.0f64, |m, p| m.max(p[0].abs()).max(p[1].abs()))
        .max(1e-30);
    let area = signed_area(&pts);
    if area.abs() <= 1e-12 * scale * scale {
        return Err(proxy_err("footprint has no area"));
    }
    if area < 0.0 {
        pts.reverse();
    }
    let n = pts.len();
    for i in 0..n {
        let turn = cross2(
            sub2(pts[(i + 1) % n], pts[i]),
            sub2(pts[(i + 2) % n], pts[(i + 1) % n]),
        );
        if turn < -1e-9 * scale * scale {
            return Err(proxy_err("polygon footprints must be convex"));
        }
    }
    Ok(pts)
}
