//! The three sections of a sea dragon use a common parameterization.

use engine_project_sim::simulation::region_lod::{Level, Region};
use glam::{Mat4, Vec3};
use std::f32::consts::{PI, TAU};

pub const SEED: u64 = 73;

pub fn regions(full: bool) -> Vec<Region> {
    let (sides, rows) = if full { (256, 1280) } else { (32, 40) };
    (0..3)
        .map(|joint| Region {
            joint,
            center: Vec3::X * (joint as f32 * 4. - 4.),
            distances: [[3., 7.], [3.5, 9.], [4., 11.]][joint],
            coarse: section(joint, sides, if full { 80 } else { 8 }),
            detail: [
                Some(section(joint, sides, rows / 2)),
                Some(section(joint, sides, rows)),
            ],
        })
        .collect()
}

pub fn pose(frame: usize) -> [Mat4; 4] {
    std::array::from_fn(|joint| {
        let angle = (frame as f32 * 0.15 + joint as f32).sin() * 0.12;
        Mat4::from_rotation_z(angle)
    })
}

pub fn eye(frame: usize) -> Vec3 {
    let t = frame as f32;
    let angle = (t - 8.).clamp(0., 24.) * TAU / 24.;
    let radius = 6. + (8. - t).max(t - 32.).max(0.) * 2.;
    Vec3::new(radius * angle.cos(), 1., radius * angle.sin())
}

// Sample a wrapped scale pattern and paired gold eyes in the face's UV space.
fn pigment(u: f32, axis: f32) -> [f32; 4] {
    let eye = Vec3::new((u - 0.5).abs() - 0.25, (axis - 2.74) * 0.6, 0.);
    let phase = u * 20. + axis * 28. + SEED as f32;
    if eye.length() < 0.018 {
        [0.01, 0.01, 0.02, 1.]
    } else if eye.length() < 0.06 {
        [1., 0.65, 0.06, 1.]
    } else {
        [0.04, 0.34 + 0.11 * (phase * TAU).cos(), 0.48, 1.]
    }
}

fn vertex(level: &mut Level, axis: f32, u: f32, lift: f32) -> u32 {
    let index = level.positions.len() as u32;
    let angle = u.fract() * TAU;
    let radial = Vec3::new(0., angle.cos(), angle.sin());
    let envelope = (axis * PI / 3.).sin().max(0.);
    let crest = (axis * 6. * PI).sin().powi(2) * 0.1;
    let radius = 0.05 + envelope * (0.9 + crest) + lift;
    let origin = Vec3::X * (axis * 4. - 6.);
    level.positions.push(origin + radius * radial);
    level.normals.push(radial);
    let joint = (axis as u16).min(2);
    let t = axis - joint as f32;
    level.joints.push([joint, joint + 1, 0, 0]);
    level.weights.push([1. - t, t, 0., 0.]);
    level.uv.push([u, axis / 3.]);
    level.colors.push(pigment(u.fract(), axis));
    index
}

fn section(joint: usize, sides: u32, rows: u32) -> Level {
    let mut level = Level::default();
    let stride = sides + 1;
    for row in 0..=rows {
        let axis = joint as f32 + row as f32 / rows as f32;
        for column in 0..=sides {
            vertex(&mut level, axis, column as f32 / sides as f32, 0.);
        }
    }
    for row in 0..rows {
        for column in 0..sides {
            let a = row * stride + column;
            let b = a + stride;
            level.indices.extend([a, a + 1, b, b, a + 1, b + 1]);
        }
    }
    // Low relief scales span several rows of the underlying skin.
    for row in (0..rows.saturating_sub(9)).step_by(10) {
        for column in (0..sides).step_by(8) {
            let axis = joint as f32 + (row + 4) as f32 / rows as f32;
            let u = (column + 2) as f32 / sides as f32;
            let tip = vertex(&mut level, axis, u, 0.035);
            let a = row * stride + column;
            let b = a + 8 * stride;
            level.indices.extend([a, a + 4, tip, a + 4, b + 4, tip]);
            level.indices.extend([b + 4, b, tip, b, a, tip]);
        }
    }
    if joint == 0 || joint == 2 {
        let end = if joint == 0 { 0 } else { rows * stride };
        for i in 1..sides - 1 {
            let mut face = [end, end + i, end + i + 1];
            if joint == 0 {
                face.reverse();
            }
            level.indices.extend(face);
        }
    }
    level
}
