//! Checks the mesh of a receiver.
use super::geometry::{corners, has_area, pick, uv_area2};
use crate::error::{LightmapError, Result, Uv2Problem};
use crate::types::BakeMesh;

/// Rejects a mesh whose lists do not match, or that has values which no surface can have.
/// `entity` is the receiver that the error names.
pub(super) fn check(mesh: &BakeMesh, entity: &str) -> Result<()> {
    let vertices = mesh.positions.len();
    if u32::try_from(vertices).is_err() {
        return Err(LightmapError::Limit {
            what: "vertices of a mesh",
            value: vertices as u64,
            max: u64::from(u32::MAX),
        });
    }
    let problem = if mesh.uv2.len() != vertices {
        let count = mesh.uv2.len();
        format!("{count} second UV coordinates for {vertices} vertices")
    } else if !mesh.normals.is_empty() && mesh.normals.len() != vertices {
        let count = mesh.normals.len();
        format!("{count} normals for {vertices} vertices")
    } else if !mesh.indices.len().is_multiple_of(3) {
        let count = mesh.indices.len();
        format!("{count} vertex indices do not form triangles")
    } else if let Some(index) = mesh.indices.iter().find(|&&i| i as usize >= vertices) {
        format!("vertex index {index} is outside a mesh of {vertices} vertices")
    } else if let Some(vertex) = non_finite(&mesh.positions) {
        format!("the position of vertex {vertex} is not finite")
    } else if let Some(vertex) = non_finite(&mesh.normals) {
        format!("the normal of vertex {vertex} is not finite")
    } else if let Some(vertex) = non_finite(&mesh.uv2) {
        format!("the second UV coordinate of vertex {vertex} is not finite")
    } else {
        return check_range(mesh, entity);
    };
    Err(LightmapError::Input {
        entity: entity.to_owned(),
        message: problem,
    })
}

fn check_range(mesh: &BakeMesh, entity: &str) -> Result<()> {
    let unit = 0.0..=1.0;
    if mesh
        .uv2
        .as_flattened()
        .iter()
        .all(|value| unit.contains(value))
    {
        return Ok(());
    }
    Err(LightmapError::InvalidUv2 {
        entity: entity.to_owned(),
        problem: Uv2Problem::OutOfRange,
    })
}

/// The first vertex with a value that is infinite or not a number.
fn non_finite<const N: usize>(values: &[[f32; N]]) -> Option<usize> {
    values
        .iter()
        .position(|value| !value.iter().all(|part| part.is_finite()))
}

/// The triangles that have an area in space. The others are dropped.
pub(super) fn triangles_with_area(mesh: &BakeMesh) -> Vec<u32> {
    (0..(mesh.indices.len() / 3) as u32)
        .filter(|&triangle| {
            corners(mesh, triangle)
                .and_then(|corners| pick(&mesh.positions, corners))
                .is_some_and(has_area)
        })
        .collect()
}

/// The area that `triangles` cover in the UV plane, whose whole is 1.
pub(super) fn uv_area(mesh: &BakeMesh, triangles: &[u32]) -> f64 {
    triangles
        .iter()
        .filter_map(|&triangle| pick(&mesh.uv2, corners(mesh, triangle)?))
        .map(|uv| uv_area2(uv).abs() / 2.0)
        .sum()
}
