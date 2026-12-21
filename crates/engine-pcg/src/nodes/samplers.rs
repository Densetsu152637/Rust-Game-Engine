//! Point samplers: grid, uniform random and Poisson-disk.
use super::{Add, BIG, checked_points, def, points_out};
use crate::data::Point;
use crate::registry::{NodeContext, NodeError, Outputs, ParamSpec, PortSpec, PortType};
use crate::rng::Rng;
use crate::surface::Aabb;
use glam::Vec3;

pub(super) fn register(add: &mut Add<'_>) {
    let out_points = || vec![PortSpec::required("points", PortType::Points)];
    add(
        def(
            "grid_sampler",
            "Grid sampler",
            "Regular grid of points over the generation bounds, snapped to the surface.",
            vec![],
            out_points(),
            vec![
                ParamSpec::float("spacing", 2.0, 0.001, BIG),
                ParamSpec::float("jitter", 0.0, 0.0, 1.0),
            ],
        ),
        grid_sampler,
    );
    add(
        def(
            "random_sampler",
            "Random sampler",
            "Uniformly distributed random points over the generation bounds.",
            vec![],
            out_points(),
            vec![ParamSpec::int("count", 100, 0, 1_000_000)],
        ),
        random_sampler,
    );
    add(
        def(
            "poisson_sampler",
            "Poisson-disk sampler",
            "Blue-noise points with a guaranteed minimum spacing (Bridson).",
            vec![],
            out_points(),
            vec![
                ParamSpec::float("min_distance", 2.0, 0.01, BIG),
                ParamSpec::int("attempts", 30, 1, 200),
                ParamSpec::int("max_points", 100_000, 1, 1_000_000),
            ],
        ),
        poisson_sampler,
    );
}

fn area(ctx: &NodeContext<'_>) -> Aabb {
    ctx.run.bounds.intersect_xz(&ctx.surface.bounds())
}

fn place(ctx: &NodeContext<'_>, x: f32, z: f32, rng: &mut Rng) -> Point {
    let mut p = Point::new(Vec3::new(x, ctx.surface.height(x, z), z));
    p.normal = ctx.surface.normal(x, z);
    p.seed = rng.next_u32();
    p
}

fn grid_sampler(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let spacing = ctx.params.float("spacing") as f32;
    let jitter = ctx.params.float("jitter") as f32;
    let area = area(ctx);
    if area.is_empty_xz() {
        return Ok(points_out(vec![]));
    }
    let size = area.size();
    let nx = (f64::from(size.x) / f64::from(spacing) + 1e-4).floor() as u64;
    let nz = (f64::from(size.z) / f64::from(spacing) + 1e-4).floor() as u64;
    if nx.saturating_mul(nz) > ctx.run.limits.max_points as u64 {
        return Err(NodeError::new(
            "pcg.limit.points",
            format!(
                "grid of {nx} x {nz} points exceeds the limit of {}",
                ctx.run.limits.max_points
            ),
        ));
    }
    let mut rng = Rng::new(ctx.seed);
    let mut out = Vec::with_capacity((nx * nz) as usize);
    for iz in 0..nz {
        for ix in 0..nx {
            let mut x = area.min.x + (ix as f32 + 0.5) * spacing;
            let mut z = area.min.z + (iz as f32 + 0.5) * spacing;
            if jitter > 0.0 {
                x += (rng.next_f32() - 0.5) * spacing * jitter;
                z += (rng.next_f32() - 0.5) * spacing * jitter;
            }
            out.push(place(ctx, x, z, &mut rng));
        }
    }
    checked_points(ctx, out)
}

fn random_sampler(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let count = ctx.params.int("count").max(0) as usize;
    if count > ctx.run.limits.max_points {
        return Err(NodeError::new(
            "pcg.limit.points",
            format!(
                "count {count} exceeds the limit of {}",
                ctx.run.limits.max_points
            ),
        ));
    }
    let area = area(ctx);
    if area.is_empty_xz() {
        return Ok(points_out(vec![]));
    }
    let mut rng = Rng::new(ctx.seed);
    let out = (0..count)
        .map(|_| {
            let x = rng.range_f32(area.min.x, area.max.x);
            let z = rng.range_f32(area.min.z, area.max.z);
            place(ctx, x, z, &mut rng)
        })
        .collect();
    checked_points(ctx, out)
}

fn poisson_sampler(ctx: &NodeContext<'_>) -> Result<Outputs, NodeError> {
    let r = ctx.params.float("min_distance") as f32;
    let attempts = ctx.params.int("attempts").max(1);
    let cap = (ctx.params.int("max_points").max(1) as usize).min(ctx.run.limits.max_points);
    let area = area(ctx);
    if area.is_empty_xz() {
        return Ok(points_out(vec![]));
    }
    let cell = r / std::f32::consts::SQRT_2;
    let (w, h) = (area.size().x, area.size().z);
    let gw = (w / cell).ceil().max(1.0) as u64;
    let gh = (h / cell).ceil().max(1.0) as u64;
    if gw.saturating_mul(gh) > 16_000_000 {
        return Err(NodeError::new(
            "pcg.limit.points",
            "min_distance is too small for the generation bounds (acceleration grid above 16M cells)",
        ));
    }
    let (gw, gh) = (gw as usize, gh as usize);
    let mut grid = vec![u32::MAX; gw * gh];
    let mut rng = Rng::new(ctx.seed);
    let mut samples: Vec<(f32, f32)> = Vec::new();
    let mut active: Vec<usize> = Vec::new();
    let cell_of = |x: f32, z: f32| {
        (
            (((x - area.min.x) / cell) as usize).min(gw - 1),
            (((z - area.min.z) / cell) as usize).min(gh - 1),
        )
    };
    let first = (
        rng.range_f32(area.min.x, area.max.x),
        rng.range_f32(area.min.z, area.max.z),
    );
    let (cx, cz) = cell_of(first.0, first.1);
    grid[cz * gw + cx] = 0;
    samples.push(first);
    active.push(0);
    while !active.is_empty() && samples.len() < cap {
        let slot = rng.below(active.len() as u32) as usize;
        let (bx, bz) = samples[active[slot]];
        let mut accepted = false;
        for _ in 0..attempts {
            let angle = rng.next_f32() * std::f32::consts::TAU;
            let radius = r * (1.0 + rng.next_f32());
            let (x, z) = (bx + angle.cos() * radius, bz + angle.sin() * radius);
            if x < area.min.x || x >= area.max.x || z < area.min.z || z >= area.max.z {
                continue;
            }
            let (cx, cz) = cell_of(x, z);
            let mut clear = true;
            'scan: for nz in cz.saturating_sub(2)..=(cz + 2).min(gh - 1) {
                for nx in cx.saturating_sub(2)..=(cx + 2).min(gw - 1) {
                    let index = grid[nz * gw + nx];
                    if index != u32::MAX {
                        let (sx, sz) = samples[index as usize];
                        if (sx - x).powi(2) + (sz - z).powi(2) < r * r {
                            clear = false;
                            break 'scan;
                        }
                    }
                }
            }
            if clear {
                grid[cz * gw + cx] = samples.len() as u32;
                active.push(samples.len());
                samples.push((x, z));
                accepted = true;
                break;
            }
        }
        if !accepted {
            active.swap_remove(slot);
        }
    }
    let mut rng = Rng::new(ctx.seed ^ 0xa5a5_a5a5);
    let out = samples
        .iter()
        .map(|&(x, z)| place(ctx, x, z, &mut rng))
        .collect();
    checked_points(ctx, out)
}
