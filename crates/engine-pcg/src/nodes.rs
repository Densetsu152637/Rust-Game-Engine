//! The built-in node library.
//!
//! Every node is a pure function of its inputs, parameters, derived seed and the surface, so
//! a run is reproducible. Point order is preserved unless a node documents otherwise.
use crate::data::{Data, Point};
use crate::registry::{
    NodeContext, NodeDefinition, NodeError, Outputs, ParamSpec, PortSpec, Registry,
};
use crate::rng::{Rng, hash_cell};
use glam::Vec3;
use std::collections::BTreeMap;

mod fields;
mod filters;
mod modifiers;
mod samplers;

const BIG: f64 = 1.0e6;

/// Implementation of one built-in kind.
type NodeImpl = fn(&NodeContext<'_>) -> Result<Outputs, NodeError>;
/// Registration callback each family of nodes adds its kinds through.
type Add<'a> = dyn FnMut(NodeDefinition, NodeImpl) + 'a;

fn def(
    kind: &str,
    title: &str,
    doc: &str,
    inputs: Vec<PortSpec>,
    outputs: Vec<PortSpec>,
    params: Vec<ParamSpec>,
) -> NodeDefinition {
    NodeDefinition {
        kind: kind.into(),
        title: title.into(),
        doc: doc.into(),
        inputs,
        outputs,
        params,
    }
}

fn points_out(points: Vec<Point>) -> Outputs {
    BTreeMap::from([("points".to_owned(), Data::points(points))])
}

fn checked_points(ctx: &NodeContext<'_>, points: Vec<Point>) -> Result<Outputs, NodeError> {
    if points.len() > ctx.run.limits.max_points {
        return Err(NodeError::new(
            "pcg.limit.points",
            format!(
                "output has {} points, above the limit of {}",
                points.len(),
                ctx.run.limits.max_points
            ),
        ));
    }
    Ok(points_out(points))
}

pub(crate) fn register_builtin(registry: &mut Registry) {
    let mut add = |d: NodeDefinition, f: NodeImpl| {
        #[allow(clippy::expect_used)] // Invariant: built-in definitions are static and valid.
        registry
            .register(d, f)
            .expect("built-in node definitions are valid");
    };
    samplers::register(&mut add);
    fields::register(&mut add);
    filters::register(&mut add);
    modifiers::register(&mut add);
}

fn point_rng(ctx: &NodeContext<'_>, point: &Point, index: usize) -> Rng {
    Rng::new(hash_cell(ctx.seed, i64::from(point.seed), index as i64, 7))
}

/// Uniform-grid neighbour lookup over point positions.
struct PointGrid {
    cell: f32,
    cells: BTreeMap<(i64, i64, i64), Vec<Vec3>>,
}

impl PointGrid {
    fn new(cell: f32) -> Self {
        Self {
            cell: cell.max(1e-4),
            cells: BTreeMap::new(),
        }
    }
    fn key(&self, p: Vec3) -> (i64, i64, i64) {
        (
            (p.x / self.cell).floor() as i64,
            (p.y / self.cell).floor() as i64,
            (p.z / self.cell).floor() as i64,
        )
    }
    fn insert(&mut self, p: Vec3) {
        self.cells.entry(self.key(p)).or_default().push(p);
    }
    /// `true` when any stored point is closer than `radius` (strictly) to `p`.
    fn any_closer_than(&self, p: Vec3, radius: f32) -> bool {
        let (kx, ky, kz) = self.key(p);
        let reach = (radius / self.cell).ceil() as i64;
        for dz in -reach..=reach {
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    if let Some(items) = self.cells.get(&(kx + dx, ky + dy, kz + dz))
                        && items.iter().any(|q| q.distance(p) < radius)
                    {
                        return true;
                    }
                }
            }
        }
        false
    }
}
