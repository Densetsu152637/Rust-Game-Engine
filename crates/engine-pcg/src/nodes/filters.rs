//! Point filters: density, height, slope, bounds and self-pruning.
use super::{Add, BIG, PointGrid, def, point_rng, points_out};
use crate::data::Point;
use crate::registry::{NodeContext, NodeError, Outputs, ParamSpec, PortSpec, PortType};
use crate::surface::Aabb;
use glam::Vec3;

pub(super) fn register(add: &mut Add<'_>) {
    let points = |name: &str| PortSpec::required(name, PortType::Points);
    let out_points = || vec![PortSpec::required("points", PortType::Points)];
    add(
        def(
            "density_filter",
            "Density filter",
            "Evaluates a field at each point, stores it as the density and keeps points by threshold or probability.",
            vec![
                points("points"),
                PortSpec::required("field", PortType::Field),
            ],
            out_points(),
            vec![
                ParamSpec::choice("mode", &["threshold", "probabilistic"], "threshold"),
                ParamSpec::float("threshold", 0.5, -BIG, BIG),
                ParamSpec::boolean("invert", false),
            ],
        ),
        density_filter,
    );
    add(
        def(
            "height_filter",
            "Height filter",
            "Keeps points whose height lies in [min, max].",
            vec![points("points")],
            out_points(),
            vec![
                ParamSpec::float("min", -BIG, -BIG, BIG),
                ParamSpec::float("max", BIG, -BIG, BIG),
            ],
        ),
        height_filter,
    );
    add(
        def(
            "slope_filter",
            "Slope filter",
            "Keeps points whose ground slope in degrees lies in [min_degrees, max_degrees].",
            vec![points("points")],
            out_points(),
            vec![
                ParamSpec::float("min_degrees", 0.0, 0.0, 90.0),
                ParamSpec::float("max_degrees", 45.0, 0.0, 90.0),
            ],
        ),
        slope_filter,
    );
    add(
        def(
            "bounds_filter",
            "Bounds filter",
            "Keeps points inside the box [min, max] (or outside it when inverted).",
            vec![points("points")],
            out_points(),
            vec![
                ParamSpec::vec3("min", [-BIG; 3], -BIG, BIG),
                ParamSpec::vec3("max", [BIG; 3], -BIG, BIG),
                ParamSpec::boolean("invert", false),
            ],
        ),
        bounds_filter,
    );
    add(
        def(
            "self_prune",
            "Self pruning",
            "Removes points closer than min_distance to an already kept point; higher density wins, then earlier index.",
            vec![points("points")],
            out_points(),
            vec![ParamSpec::float("min_distance", 1.0, 0.001, BIG)],
        ),
        self_prune,
    );
}

fn density_filter(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let field = ctx.field("field")?;
    let fcx = ctx.field_context();
    let threshold = ctx.params.float("threshold") as f32;
    let invert = ctx.params.boolean("invert");
    let probabilistic = ctx.params.string("mode") == "probabilistic";
    let mut out = Vec::new();
    for (index, point) in ctx.points("points")?.iter().enumerate() {
        let value = field.eval(&fcx, point.position.x, point.position.z);
        let keep = if probabilistic {
            let chance = if invert { 1.0 - value } else { value };
            point_rng(ctx, point, index).next_f32() < chance
        } else {
            (value >= threshold) != invert
        };
        if keep {
            out.push(Point {
                density: value.clamp(0.0, 1.0),
                ..*point
            });
        }
    }
    Ok(points_out(out))
}

fn filter(ctx: &NodeContext<'_>, keep: impl Fn(&Point) -> bool) -> Result<Outputs, NodeError> {
    Ok(points_out(
        ctx.points("points")?
            .iter()
            .filter(|p| keep(p))
            .copied()
            .collect(),
    ))
}

fn height_filter(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let (lo, hi) = (
        ctx.params.float("min") as f32,
        ctx.params.float("max") as f32,
    );
    filter(ctx, |p| p.position.y >= lo && p.position.y <= hi)
}

fn slope_filter(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let (lo, hi) = (
        ctx.params.float("min_degrees") as f32,
        ctx.params.float("max_degrees") as f32,
    );
    filter(ctx, |p| {
        let slope = p.normal.y.clamp(-1.0, 1.0).acos().to_degrees();
        slope >= lo - 1e-4 && slope <= hi + 1e-4
    })
}

fn bounds_filter(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let to_vec = |a: [f64; 3]| Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32);
    let bounds = Aabb {
        min: to_vec(ctx.params.vec3("min")),
        max: to_vec(ctx.params.vec3("max")),
    };
    let invert = ctx.params.boolean("invert");
    filter(ctx, |p| bounds.contains(p.position) != invert)
}

fn self_prune(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let radius = ctx.params.float("min_distance") as f32;
    let points = ctx.points("points")?;
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by(|&a, &b| {
        points[b]
            .density
            .total_cmp(&points[a].density)
            .then(a.cmp(&b))
    });
    let mut grid = PointGrid::new(radius);
    let mut kept = Vec::new();
    for index in order {
        let p = points[index].position;
        if !grid.any_closer_than(p, radius) {
            grid.insert(p);
            kept.push(index);
        }
    }
    kept.sort_unstable();
    Ok(points_out(kept.into_iter().map(|i| points[i]).collect()))
}
