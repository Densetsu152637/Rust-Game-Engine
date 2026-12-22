//! Source mesh of a destructible body and its Voronoi fracture.
use super::{Destructible3D, FracturePattern};
use crate::Result;
use crate::simulation::invalid;
use crate::simulation::physics::{CombineRule, PhysicsBody3D, Shape};
use engine_destruction::{Fracture, Limits, Mesh, Pattern};
use glam::Vec3;

fn convert(error: engine_destruction::Error) -> crate::Error {
    invalid(format!("engine.Destructible3D fracture failed: {error}"))
}
fn source_mesh(config: &Destructible3D, body: &PhysicsBody3D, scale: Vec3) -> Result<Mesh> {
    if let Some(mesh) = &config.mesh {
        let positions = mesh
            .vertices
            .iter()
            .map(|v| Vec3::from(*v) * scale)
            .collect();
        return Ok(Mesh::new(positions, mesh.indices.clone()));
    }
    match body.shape {
        Shape::Box => Ok(Mesh::cuboid(Vec3::from(body.half_extents) * scale)),
        Shape::ConvexHull => {
            let points: Vec<Vec3> = body.points.iter().map(|p| Vec3::from(*p) * scale).collect();
            Mesh::from_convex_points(&points).map_err(convert)
        }
        _ => Err(invalid(
            "engine.Destructible3D needs a box or convex_hull body, or an authored mesh",
        )),
    }
}
pub(super) fn compute(
    config: &Destructible3D,
    body: &PhysicsBody3D,
    scale: Vec3,
    impact: Option<Vec3>,
) -> Result<Fracture> {
    let mesh = source_mesh(config, body, scale)?;
    let count = config.fragment_count as usize;
    let pattern = match config.pattern {
        FracturePattern::Uniform => Pattern::Uniform {
            count,
            seed: config.seed,
        },
        FracturePattern::Impact => Pattern::Impact {
            count,
            seed: config.seed,
            point: impact.unwrap_or(Vec3::from(config.impact_point) * scale),
            radius: config.impact_radius,
        },
    };
    engine_destruction::fracture(&mesh, &pattern, &Limits::default()).map_err(convert)
}
pub(super) fn combine(rule: engine_physics::CombineRule) -> CombineRule {
    match rule {
        engine_physics::CombineRule::Average => CombineRule::Average,
        engine_physics::CombineRule::Min => CombineRule::Min,
        engine_physics::CombineRule::Max => CombineRule::Max,
        engine_physics::CombineRule::Multiply => CombineRule::Multiply,
    }
}
