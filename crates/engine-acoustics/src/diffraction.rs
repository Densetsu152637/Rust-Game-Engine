//! Edge diffraction of the direct path, up to two edges (section 5.4.1b).
//!
//! # Model
//!
//! Each candidate edge `e` of a straight segment `A -> B` gives the shortest
//! path `A -> E -> B` over the edge segment and its path-length excess
//! `delta_e = |AE| + |EB| - |AB|`. Per band the Fresnel-Kirchhoff parameter is
//! `v = sqrt(4 delta / lambda_b)` and the knife-edge loss is the ITU-R P.526
//! approximation
//!
//! ```text
//! J(v) = max(0, 6.9 + 20 log10(sqrt((v - 0.1)^2 + 1) + v - 0.1)) dB
//! ```
//!
//! evaluated at `+v` when the segment is blocked (geometric shadow) and at `-v`
//! when it is clear. `J` is continuous, 6.0 dB at `v = 0`, exactly 0 below
//! `v = -0.78`, and larger for shorter wavelengths, so low bands reach further
//! into the shadow. With `F^2 = 10^(-J / 10)` and the edge's own transmission
//! `T_e`, an edge carries `g_e = F^2 + (1 - F^2) T_e`, weighted by a
//! raised-cosine window `w(delta)` (1 up to half the detour limit, 0 at it) and
//! by the energy `L_e` of its two legs `A -> E` and `E -> B`, which are
//! evaluated by the same rule one level down. A segment's energy is
//!
//! * blocked: `E = max(T_ab, max_e w g_e L_e)`, where `T_ab` is the
//!   transmission along the segment: the best path around an edge, or through
//!   the occluder;
//! * clear: `E = min_e (1 - w (1 - f_e))` with `f_e = g_e L_e + (1 - L_e) r_e`,
//!   where `r_e` rises linearly from 0 at grazing (`g_e = 0.25 + 0.75 T_e`) to
//!   1 at `g_e = 1`: a grazing edge attenuates the direct sound (half the
//!   Fresnel zone is blocked at grazing) and meets the shadow-side value
//!   `g_e L_e` there, while an edge far from the line of sight has no effect
//!   whatever its legs;
//! * at the bottom level (legs of a second edge): `T_ab` when blocked, else 1.
//!
//! The direct path is the segment source -> listener with two levels, so a path
//! may bend around two edges (both sides of a pillar, a door jamb then a
//! corner). Amplitude gains are the square roots of the energies.
//!
//! # Continuity at the shadow boundary
//!
//! A segment changes from clear to blocked exactly when it grazes an edge `e*`,
//! where `delta_e* = 0`, so `v = 0` on both sides and `g_e* = 0.25 + 0.75 T_e*`
//! from either formula (its legs run along the segment and are clear). Every
//! other edge has `delta > 0`: in view its term exceeds `e*`'s (so the minimum
//! is `e*`), in the shadow it is below (so the maximum is `e*`) when the edges
//! share a material. The same holds for each leg, so a second edge entering or
//! leaving a leg's shadow is continuous too, and the window makes edges enter
//! and leave the candidate set at zero weight. The mixer additionally ramps
//! every published gain over `PARAM_RAMP_FRAMES`.
//!
//! # Limits and cost
//!
//! At most two edges per path; edge endpoints act as the nearest point on the
//! segment (no separate vertex diffraction); the wedge angle is not used (every
//! edge diffracts like a thin screen, which overestimates the loss behind wide
//! wedges by a few dB); curved occluders tessellated finer than
//! [`crate::edges::MAX_WEDGE_ANGLE_DEG`] have no edges; a blocked direct path
//! with no usable edge keeps the volumetric occlusion result; the candidate
//! query stops at [`MAX_DIFFRACTION_CANDIDATES`] edges, so in very dense
//! geometry the set can depend on traversal order. Per source the work is
//! bounded by [`MAX_DIFFRACTION_TESTS`]: at most `8 + 8 * 2 * 4` segment
//! evaluations of a few rays each.

use crate::direct::ListenerFrame;
use crate::edges::Edge;
use crate::math::{self, Aabb, Vec3};
use crate::world::ray_offset;
use crate::{AcousticWorld, BANDS, BandGains, DirectPath};
use engine_audio::acoustic::BAND_CENTERS_HZ;

/// Most edges whose detour is computed per source (the query stops there).
pub const MAX_DIFFRACTION_CANDIDATES: usize = 256;
/// Edges evaluated per segment, shortest detour first: for the direct path and
/// for each leg of one of its edges.
pub const MAX_DIFFRACTION_TESTS: [usize; 2] = [8, 4];
/// Allowed range of the detour limit, in metres.
pub const DETOUR_RANGE_M: (f32, f32) = (0.1, 100.0);

/// Diffraction settings of one propagation update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiffractionSettings {
    /// Largest path-length excess `delta` of a considered edge, in metres.
    pub max_detour_m: f32,
    pub speed_of_sound: f32,
}

/// One candidate edge in world space.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    delta: f32,
    point: Vec3,
    edge: Edge,
}

/// Knife-edge loss `J(v)` in dB (ITU-R P.526 approximation, clamped at 0).
#[must_use]
pub fn knife_edge_loss_db(v: f32) -> f32 {
    let x = v - 0.1;
    (6.9 + 20.0 * ((x * x + 1.0).sqrt() + x).log10()).max(0.0)
}

/// Raised-cosine taper: 1 up to half of `max`, 0 at `max` and beyond.
fn window(delta: f32, max: f32) -> f32 {
    let half = 0.5 * max;
    if delta <= half {
        1.0
    } else if delta >= max {
        0.0
    } else {
        let c = (std::f32::consts::FRAC_PI_2 * (delta - half) / half).cos();
        c * c
    }
}

/// Per-band edge energy `g_e` for detour `delta` on the given side.
fn edge_energy(delta: f32, shadow: bool, transmission: &BandGains, c: f32) -> BandGains {
    std::array::from_fn(|b| {
        let lambda = c / BAND_CENTERS_HZ[b];
        let v = (4.0 * delta.max(0.0) / lambda).sqrt();
        let loss = knife_edge_loss_db(if shadow { v } else { -v });
        let f2 = 10f32.powf(-loss / 10.0);
        f2 + (1.0 - f2) * transmission[b]
    })
}

/// In-view energy of an edge with energy `g` (at most 1) whose legs carry
/// `legs`: `g legs` at grazing, where it meets the shadow-side value, rising
/// to 1 (no effect) as `g` reaches 1 far from grazing, whatever the legs.
fn lit_energy(g: f32, legs: f32, transmission: f32) -> f32 {
    // `g` at grazing (`v = 0`, `F^2 = 1/4`).
    let grazing = 0.25 + 0.75 * transmission;
    if grazing >= 1.0 {
        return 1.0;
    }
    let rise = ((g - grazing) / (1.0 - grazing)).clamp(0.0, 1.0);
    g * legs + (1.0 - legs) * rise
}

/// Point on segment `a -> b` minimising `|s - p| + |p - l|`, by unfolding the
/// two distances into one plane around the edge line.
fn detour_point(a: Vec3, b: Vec3, s: Vec3, l: Vec3) -> Option<Vec3> {
    let ab = math::sub(b, a);
    let len = math::length(ab);
    let u = math::normalize(ab)?;
    let along = |p: Vec3| math::dot(math::sub(p, a), u);
    let radial = |p: Vec3, t: f32| math::length(math::sub(math::sub(p, a), math::scale(u, t)));
    let (ts, tl) = (along(s), along(l));
    let (rs, rl) = (radial(s, ts), radial(l, tl));
    let t = if rs + rl > 1e-9 {
        (ts * rl + tl * rs) / (rs + rl)
    } else {
        0.5 * (ts + tl)
    };
    Some(math::add(a, math::scale(u, t.clamp(0.0, len))))
}

/// `p` lies strictly inside the solid sector of a two-faced edge at `point`.
fn inside_solid(edge: &Edge, point: Vec3, p: Vec3) -> bool {
    if edge.faces[1] == [0.0; 3] {
        return false;
    }
    let [f1, f2] = edge.faces;
    let n = math::cross(f1, f2);
    let d = math::sub(p, point);
    math::dot(math::cross(f1, d), n) > 0.0 && math::dot(math::cross(d, f2), n) > 0.0
}

/// World-space bounds of the ellipsoid of points with detour at most `max`.
fn detour_bounds(s: Vec3, l: Vec3, max: f32) -> Aabb {
    let d = math::length(math::sub(l, s));
    let a = 0.5 * (d + max);
    let b2 = (a * a - 0.25 * d * d).max(0.0);
    let u = math::normalize(math::sub(l, s)).unwrap_or([1.0, 0.0, 0.0]);
    let c = math::scale(math::add(s, l), 0.5);
    let half: Vec3 =
        std::array::from_fn(|i| (a * a * u[i] * u[i] + b2 * (1.0 - u[i] * u[i])).sqrt());
    Aabb {
        min: std::array::from_fn(|i| c[i] - half[i]),
        max: std::array::from_fn(|i| c[i] + half[i]),
    }
}

fn overlaps(a: &Aabb, b: &Aabb) -> bool {
    (0..3).all(|i| a.min[i] <= b.max[i] && a.max[i] >= b.min[i])
}

/// Edges within the detour limit, sorted by detour (then by discovery order).
fn candidates(world: &AcousticWorld, s: Vec3, l: Vec3, max: f32) -> Vec<Candidate> {
    let bounds = detour_bounds(s, l, max);
    let direct = math::length(math::sub(l, s));
    let mut out: Vec<Candidate> = Vec::new();
    for (index, record) in world.records.iter().enumerate() {
        if out.len() >= MAX_DIFFRACTION_CANDIDATES {
            break;
        }
        if record.world_box.is_empty() || !overlaps(&record.world_box, &bounds) {
            continue;
        }
        let inst = &world.instances[index];
        let local = bounds.transformed(&inst.object_from_world);
        let edges = &world.edges;
        edges.query(record.mesh, &local, |i| {
            if let Some(c) = to_world(
                &edges.edges[i as usize],
                &inst.world_from_object,
                s,
                l,
                direct,
            ) && c.delta <= max
            {
                out.push(c);
            }
            out.len() < MAX_DIFFRACTION_CANDIDATES
        });
    }
    out.sort_by(|x, y| x.delta.total_cmp(&y.delta));
    out
}

fn to_world(edge: &Edge, m: &crate::Affine3, s: Vec3, l: Vec3, direct: f32) -> Option<Candidate> {
    let a = math::transform_point(m, edge.a);
    let b = math::transform_point(m, edge.b);
    let u = math::normalize(math::sub(b, a))?;
    // Faces stay perpendicular to the edge under non-uniform scale.
    let face = |f: Vec3| -> Vec3 {
        if f == [0.0; 3] {
            return f;
        }
        let w = math::transform_vector(m, f);
        math::normalize(math::sub(w, math::scale(u, math::dot(w, u)))).unwrap_or([0.0; 3])
    };
    let point = detour_point(a, b, s, l)?;
    let delta = math::length(math::sub(point, s)) + math::length(math::sub(l, point)) - direct;
    Some(Candidate {
        delta: delta.max(0.0),
        point,
        edge: Edge {
            a,
            b,
            faces: [face(edge.faces[0]), face(edge.faces[1])],
            transmission: edge.transmission,
        },
    })
}

/// Segment end points; an end on an edge gets a small margin so the ray does
/// not hit the faces that meet there.
#[derive(Clone, Copy, Debug)]
struct Segment {
    a: Vec3,
    b: Vec3,
    a_on_edge: bool,
    b_on_edge: bool,
}

impl Segment {
    /// Whether anything blocks the segment, and its energy transmission.
    fn trace(&self, world: &AcousticWorld) -> (bool, BandGains) {
        let length = math::length(math::sub(self.b, self.a));
        let Some(dir) = math::normalize(math::sub(self.b, self.a)) else {
            return (false, [1.0; BANDS]);
        };
        let margin = |p: Vec3, on: bool| if on { 1e-3 + 10.0 * ray_offset(p) } else { 0.0 };
        let (m0, m1) = (
            margin(self.a, self.a_on_edge),
            margin(self.b, self.b_on_edge),
        );
        if length <= m0 + m1 {
            return (false, [1.0; BANDS]);
        }
        let start = math::add(self.a, math::scale(dir, m0));
        let span = length - m0 - m1;
        if world.nearest(start, dir, 0.0, span, u8::MAX).is_none() {
            return (false, [1.0; BANDS]);
        }
        let end = math::add(start, math::scale(dir, span));
        (true, crate::direct::transmission_to(world, start, end))
    }
}

/// Energy per band arriving over `segment` with up to `depth` diffracting
/// edges, by the rule of the module documentation, and whether any edge
/// contributed (always `true` when the segment is clear).
fn segment_energy(
    world: &AcousticWorld,
    segment: Segment,
    depth: usize,
    settings: &DiffractionSettings,
) -> (BandGains, bool) {
    let (blocked, through) = segment.trace(world);
    if depth == 0 {
        return (if blocked { through } else { [1.0; BANDS] }, !blocked);
    }
    let max = settings.max_detour_m;
    let tests = MAX_DIFFRACTION_TESTS[MAX_DIFFRACTION_TESTS.len() - depth];
    let mut energy = if blocked { through } else { [1.0; BANDS] };
    let mut used = !blocked;
    for c in candidates(world, segment.a, segment.b, max)
        .iter()
        .take(tests)
    {
        // The edge a leg starts or ends on is not a candidate for that leg,
        // and an edge with both ends in its solid sector (a room corner seen
        // from inside) cannot bend sound between them. One end in the sector
        // is the usual shadow case: that leg crosses the solid and is
        // evaluated (blocked) one level down.
        let at = |p: Vec3, on: bool| on && math::length(math::sub(c.point, p)) < 1e-3;
        if at(segment.a, segment.a_on_edge)
            || at(segment.b, segment.b_on_edge)
            || (inside_solid(&c.edge, c.point, segment.a)
                && inside_solid(&c.edge, c.point, segment.b))
        {
            continue;
        }
        let leg = |a: Vec3, a_on_edge: bool, b: Vec3, b_on_edge: bool| Segment {
            a,
            b,
            a_on_edge,
            b_on_edge,
        };
        let (first, _) = segment_energy(
            world,
            leg(segment.a, segment.a_on_edge, c.point, true),
            depth - 1,
            settings,
        );
        let (second, _) = segment_energy(
            world,
            leg(c.point, true, segment.b, segment.b_on_edge),
            depth - 1,
            settings,
        );
        let legs: BandGains = std::array::from_fn(|i| first[i] * second[i]);
        if legs.iter().all(|l| *l == 0.0) {
            continue;
        }
        used = true;
        let w = window(c.delta, max);
        let g = edge_energy(
            c.delta,
            blocked,
            &c.edge.transmission,
            settings.speed_of_sound,
        );
        for b in 0..BANDS {
            energy[b] = if blocked {
                energy[b].max(w * g[b] * legs[b])
            } else {
                energy[b].min(1.0 - w * (1.0 - lit_energy(g[b], legs[b], c.edge.transmission[b])))
            };
        }
    }
    (energy, used)
}

/// Replaces the direct gains of `direct` (from [`crate::direct::direct_path`])
/// with the diffraction model of the module documentation (paths around up
/// to two edges). The visible fraction, distance and direction are kept; a
/// blocked path with no usable edge keeps `direct`.
#[must_use]
pub fn diffract_direct(
    world: &AcousticWorld,
    listener: &ListenerFrame,
    source: Vec3,
    direct: DirectPath,
    settings: &DiffractionSettings,
) -> DirectPath {
    let segment = Segment {
        a: source,
        b: listener.position,
        a_on_edge: false,
        b_on_edge: false,
    };
    let (energy, used) = segment_energy(world, segment, MAX_DIFFRACTION_TESTS.len(), settings);
    if !used {
        return direct;
    }
    DirectPath {
        gains: energy.map(|e| e.clamp(0.0, 1.0).sqrt()),
        ..direct
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knife_edge_loss_is_continuous_and_six_db_at_grazing() {
        assert!((knife_edge_loss_db(0.0) - 6.03).abs() < 0.05);
        assert_eq!(knife_edge_loss_db(-0.8), 0.0);
        let mut prev = knife_edge_loss_db(-3.0);
        let mut v = -3.0;
        while v < 10.0 {
            v += 0.001;
            let j = knife_edge_loss_db(v);
            assert!(j >= prev && j - prev < 0.05, "{v}: {prev} -> {j}");
            prev = j;
        }
    }

    #[test]
    fn the_detour_point_unfolds_around_the_edge() {
        // Edge along z through the origin; S and L symmetric in x, offset in z.
        let p = detour_point(
            [0.0, 0.0, -5.0],
            [0.0, 0.0, 5.0],
            [-1.0, -1.0, 0.0],
            [1.0, -3.0, 2.0],
        )
        .unwrap();
        // Radial distances sqrt(2) and sqrt(10): t = (0 * r_l + 2 * r_s) / (r_s + r_l).
        let (rs, rl) = (2f32.sqrt(), 10f32.sqrt());
        assert!((p[2] - 2.0 * rs / (rs + rl)).abs() < 1e-5, "{p:?}");
        // Clamped to the segment.
        let q = detour_point(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 5.0],
            [-1.0, 0.0, 5.0],
        )
        .unwrap();
        assert_eq!(q, [0.0, 0.0, 1.0]);
    }

    #[test]
    fn the_window_tapers_to_zero_at_the_limit() {
        assert_eq!(window(1.0, 10.0), 1.0);
        assert!((window(7.5, 10.0) - 0.5).abs() < 1e-6);
        assert_eq!(window(10.0, 10.0), 0.0);
    }
}
