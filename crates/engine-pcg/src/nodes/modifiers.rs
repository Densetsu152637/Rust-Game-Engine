//! Point modifiers, set operations and the weighted spawner.
use super::{Add, BIG, PointGrid, checked_points, def, point_rng, points_out};
use crate::data::{Data, Instance, InstanceKind, Point};
use crate::registry::{NodeContext, NodeError, Outputs, ParamSpec, PortSpec, PortType};
use glam::{Quat, Vec3};
use serde_json::Value;
use std::collections::BTreeMap;

pub(super) fn register(add: &mut Add<'_>) {
    let points = |name: &str| PortSpec::required(name, PortType::Points);
    let out_points = || vec![PortSpec::required("points", PortType::Points)];
    add(
        def(
            "transform_points",
            "Transform points",
            "Randomizes position, yaw, pitch/roll and scale per point and optionally aligns to the ground normal.",
            vec![points("points")],
            out_points(),
            vec![
                ParamSpec::vec3("position_jitter", [0.0; 3], 0.0, BIG),
                ParamSpec::vec3("offset", [0.0; 3], -BIG, BIG),
                ParamSpec::boolean("snap_to_surface", true),
                ParamSpec::float("yaw_min_degrees", 0.0, -3600.0, 3600.0),
                ParamSpec::float("yaw_max_degrees", 0.0, -3600.0, 3600.0),
                ParamSpec::float("tilt_max_degrees", 0.0, 0.0, 90.0),
                ParamSpec::float("scale_min", 1.0, 0.0001, 10_000.0),
                ParamSpec::float("scale_max", 1.0, 0.0001, 10_000.0),
                ParamSpec::boolean("uniform_scale", true),
                ParamSpec::boolean("align_to_normal", false),
            ],
        ),
        transform_points,
    );
    add(
        def(
            "merge",
            "Merge",
            "Union of two point sets (a then b); points of b within dedupe_distance of a point of a are dropped.",
            vec![points("a"), points("b")],
            out_points(),
            vec![ParamSpec::float("dedupe_distance", 0.0, 0.0, BIG)],
        ),
        merge,
    );
    add(
        def(
            "difference",
            "Difference",
            "Points of a that are not within radius of any point of b.",
            vec![points("a"), points("b")],
            out_points(),
            vec![ParamSpec::float("radius", 1.0, 0.0, BIG)],
        ),
        difference,
    );

    // Spawner.
    add(
        def(
            "spawner",
            "Spawner",
            "Turns points into instances, choosing a prefab or mesh asset per point by weight.",
            vec![points("points")],
            vec![PortSpec::required("instances", PortType::Instances)],
            vec![ParamSpec::entries("entries")],
        ),
        spawner,
    );
}

fn transform_points(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let p = &ctx.params;
    let v3 = |name: &str| {
        let a = p.vec3(name);
        Vec3::new(a[0] as f32, a[1] as f32, a[2] as f32)
    };
    let (jitter, offset) = (v3("position_jitter"), v3("offset"));
    let snap = p.boolean("snap_to_surface");
    let (yaw_lo, yaw_hi) = (
        p.float("yaw_min_degrees") as f32,
        p.float("yaw_max_degrees") as f32,
    );
    let tilt = p.float("tilt_max_degrees") as f32;
    let (s_lo, s_hi) = (p.float("scale_min") as f32, p.float("scale_max") as f32);
    let uniform = p.boolean("uniform_scale");
    let align = p.boolean("align_to_normal");
    let mut out = Vec::new();
    for (index, point) in ctx.points("points")?.iter().enumerate() {
        let mut rng = point_rng(ctx, point, index);
        let mut q = *point;
        q.position.x += rng.range_f32(-jitter.x, jitter.x);
        q.position.z += rng.range_f32(-jitter.z, jitter.z);
        if snap {
            q.position.y = ctx.surface.height(q.position.x, q.position.z);
            q.normal = ctx.surface.normal(q.position.x, q.position.z);
        }
        q.position.y += rng.range_f32(-jitter.y, jitter.y);
        q.position += offset;
        let base = if align {
            Quat::from_rotation_arc(Vec3::Y, q.normal)
        } else {
            Quat::IDENTITY
        };
        let yaw = Quat::from_rotation_y(rng.range_f32(yaw_lo, yaw_hi).to_radians());
        let tilt_q = if tilt > 0.0 {
            Quat::from_euler(
                glam::EulerRot::XYZ,
                rng.range_f32(-tilt, tilt).to_radians(),
                0.0,
                rng.range_f32(-tilt, tilt).to_radians(),
            )
        } else {
            Quat::IDENTITY
        };
        q.rotation = (base * yaw * tilt_q * point.rotation).normalize();
        let factor = if uniform {
            Vec3::splat(rng.range_f32(s_lo, s_hi))
        } else {
            Vec3::new(
                rng.range_f32(s_lo, s_hi),
                rng.range_f32(s_lo, s_hi),
                rng.range_f32(s_lo, s_hi),
            )
        };
        q.scale = point.scale * factor;
        out.push(q);
    }
    Ok(points_out(out))
}

fn merge(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let (a, b) = (ctx.points("a")?, ctx.points("b")?);
    let dedupe = ctx.params.float("dedupe_distance") as f32;
    let mut out: Vec<Point> = a.as_ref().clone();
    if dedupe > 0.0 {
        let mut grid = PointGrid::new(dedupe);
        a.iter().for_each(|p| grid.insert(p.position));
        out.extend(
            b.iter()
                .filter(|p| !grid.any_closer_than(p.position, dedupe)),
        );
    } else {
        out.extend(b.iter());
    }
    checked_points(ctx, out)
}

fn difference(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let (a, b) = (ctx.points("a")?, ctx.points("b")?);
    let radius = ctx.params.float("radius") as f32;
    let mut grid = PointGrid::new(radius.max(0.01));
    b.iter().for_each(|p| grid.insert(p.position));
    Ok(points_out(
        a.iter()
            .filter(|p| !(radius > 0.0 && grid.any_closer_than(p.position, radius)))
            .copied()
            .collect(),
    ))
}

// ---------------------------------------------------------------------------------------
// Spawner
// ---------------------------------------------------------------------------------------

fn spawner(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let entries = ctx
        .params
        .value("entries")
        .as_array()
        .cloned()
        .unwrap_or_default();
    let choices: Vec<(InstanceKind, String, f64)> = entries
        .iter()
        .filter_map(|entry| {
            let asset = entry.get("asset")?.as_str()?.to_owned();
            let kind = match entry.get("kind").and_then(Value::as_str) {
                Some("prefab") => InstanceKind::Prefab,
                _ => InstanceKind::Mesh,
            };
            Some((
                kind,
                asset,
                entry.get("weight").and_then(Value::as_f64).unwrap_or(1.0),
            ))
        })
        .collect();
    let total: f64 = choices.iter().map(|c| c.2).sum();
    if choices.is_empty() || total <= 0.0 {
        return Err(NodeError::failed("spawner needs at least one entry"));
    }
    let points = ctx.points("points")?;
    if points.len() > ctx.run.limits.max_instances {
        return Err(NodeError::new(
            "pcg.limit.instances",
            format!(
                "{} points would spawn more than the limit of {} instances",
                points.len(),
                ctx.run.limits.max_instances
            ),
        ));
    }
    let instances = points
        .iter()
        .enumerate()
        .map(|(index, point)| {
            let mut target = point_rng(ctx, point, index).next_f64() * total;
            let mut chosen = &choices[choices.len() - 1];
            for choice in &choices {
                if target < choice.2 {
                    chosen = choice;
                    break;
                }
                target -= choice.2;
            }
            Instance {
                position: point.position.to_array(),
                rotation: point.rotation.to_array(),
                scale: point.scale.to_array(),
                kind: chosen.0,
                asset: chosen.1.clone(),
            }
        })
        .collect();
    Ok(BTreeMap::from([(
        "instances".to_owned(),
        Data::instances(instances),
    )]))
}
