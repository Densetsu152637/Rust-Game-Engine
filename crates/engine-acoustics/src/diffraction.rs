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
//! by a rank weight (below) and by the reach of its detour point (1 when the
//! shortest path over the edge's line crosses the segment, falling to 0 one
//! edge length past an end, so the facets of a polygonal rim do not each
//! count), and by the energy `L_e` of its two legs `A -> E` and `E -> B`,
//! which are evaluated by the same rule one level down. A segment's energy is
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
//! corner). It is not chosen by its own hard shadow test: both formulas are
//! blended by a visible fraction `v` of the source sphere,
//! `E = v E_clear + (1 - v) E_blocked`, with `T_ab` the mean transmission of
//! the blocked occlusion rays of [`crate::direct::direct_path`].
//!
//! The rays' counted fraction `v_r` moves in steps of one ray, so near an
//! edge `v` comes from the geometry instead. Each edge's shadow plane runs
//! through the listener and the edge; at signed distance `x` (in source
//! radii) from the source centre it leaves the disc coverage
//! `c(x) = 1 - (acos x - x sqrt(1 - x^2)) / pi` of the source on its lit side
//! (0 at `x <= -1`, 1/2 at 0, 1 at `x >= 1`). The geometric fraction is
//! `v_g = prod_e (1 - k_e min(1, 3 - |x_e|)^+ (1 - c(x_e)))`, where the
//! clarity `k_e` is the edge's term weight times how clearly it is a
//! silhouette seen from the listener (fading out as a face turns edge-on to
//! the plane or the listener moves between its faces), and the blend uses
//! `v = v_r + W (v_g - v_r)` with `W = max_e k_e min(1, 2 - |x_e|)^+`. While a
//! clear silhouette's plane cuts the source sphere (`|x| < 1`) `v` is the
//! continuous coverage; between one and two radii the coverage is already 0
//! or 1 and agrees with the rays while `W` fades out; past three radii an
//! edge has no effect. A point source (radius 0) uses `v_r` alone (hard).
//! Without edges this is exactly the volumetric result `v + (1 - v) T`, so
//! smooth occluders (round pillars) keep their sampled soft shadow.
//! Amplitude gains are the square roots of the energies.
//!
//! Each segment evaluates its candidates shortest detour first within a
//! budget ([`MAX_DIFFRACTION_TESTS`]). The budget is soft: a candidate's rank
//! is the mass (reach times window) of the candidates before it, those within
//! `RANK_SOFTNESS` of the detour limit counting partly, and its rank weight
//! falls from 1 to 0 as that rank goes from `budget - 1` to `budget`. A
//! candidate overtaken by another therefore fades out instead of dropping.
//!
//! # Continuity at the shadow boundary
//!
//! A segment changes from clear to blocked exactly when it grazes an edge `e*`,
//! where `delta_e* = 0`, so `v = 0` on both sides and `g_e* = 0.25 + 0.75 T_e*`
//! from either formula (its legs run along the segment and are clear). Every
//! other edge has `delta > 0`: in view its term exceeds `e*`'s (so the minimum
//! is `e*`), in the shadow it is below (so the maximum is `e*`) when the edges
//! share a material. The same holds for each leg, so a second edge entering or
//! leaving a leg's shadow is continuous too, and the window, reach and rank
//! weight make edges enter and leave the evaluated set at zero weight. For
//! the direct path the blend by `v` replaces the hard switch, and across a
//! box edge `v` is the geometric coverage, so with the default source radius
//! (0.25 m) a sweep past a screen or square pillar changes by at most about
//! 0.07 dB per millimetre in any band; the steps of `v_r` (1/16 with the
//! default 16 rays) only reach the gain where no edge's plane is near. A
//! point source (radius 0) has a hard `v` and relies on the argument above
//! (about 0.005 in amplitude at grazing). Legs are still
//! traced hard, so a further edge entering a leg of a two-edge path while
//! that path has weight steps (a path needing three edges, such as over the
//! cap of a short round pillar: about 0.04 in energy at 63 Hz).
//! The mixer additionally ramps every published gain over
//! `PARAM_RAMP_FRAMES`.
//!
//! # Limits and cost
//!
//! At most two edges per path; edge endpoints act as the nearest point on the
//! segment (no separate vertex diffraction); the wedge angle is not used (every
//! edge diffracts like a thin screen, which overestimates the loss behind wide
//! wedges by a few dB); curved occluders tessellated finer than
//! [`crate::edges::MAX_WEDGE_ANGLE_DEG`] have no edges (they keep the
//! volumetric soft shadow); the candidate query stops at
//! [`MAX_DIFFRACTION_CANDIDATES`] edges, so in very dense geometry the set can
//! depend on traversal order; a segment evaluates at most twice its budget
//! (a hard cap reached only in dense clusters of near-equal detours). Per
//! source the work is bounded by [`MAX_DIFFRACTION_TESTS`]: typically about
//! `9 + 9 * 2 * 5` segment evaluations of a few rays each, at most
//! `1 + 16 * 2 * (1 + 8 * 2)`.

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
    /// Speed of sound, in m/s.
    pub speed_of_sound: f32,
}

/// One candidate edge in world space.
#[derive(Clone, Copy, Debug)]
struct Candidate {
    delta: f32,
    /// 1 when the shortest path over the edge's line crosses the segment,
    /// falling to 0 as it moves one edge length past an end (see
    /// [`detour_point`]).
    reach: f32,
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
/// two distances into one plane around the edge line, and its reach: 1 when
/// the minimum over the whole line lies on the segment, falling linearly to 0
/// as it moves one segment length past an end. A clamped point is a vertex
/// the neighbouring edge also reaches (a polygonal rim yields one candidate
/// per facet otherwise), so far-clamped candidates fade out and are dropped.
fn detour_point(a: Vec3, b: Vec3, s: Vec3, l: Vec3) -> Option<(Vec3, f32)> {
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
    let clamped = t.clamp(0.0, len);
    let reach = (1.0 - (t - clamped).abs() / len).clamp(0.0, 1.0);
    Some((math::add(a, math::scale(u, clamped)), reach))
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
                && c.reach > 0.0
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
    let (point, reach) = detour_point(a, b, s, l)?;
    let delta = math::length(math::sub(point, s)) + math::length(math::sub(l, point)) - direct;
    Some(Candidate {
        delta: delta.max(0.0),
        reach,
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

/// One usable edge of a segment: its detour, total weight (detour window
/// times rank taper), transmission and leg energy.
struct EdgeTerm {
    delta: f32,
    weight: f32,
    transmission: BandGains,
    legs: BandGains,
    /// Detour point and world-space edge, for the edge's shadow plane.
    point: Vec3,
    edge: Edge,
}

/// Width of the soft rank: candidates whose detours differ by more than this
/// fraction of the detour limit are strictly ordered.
const RANK_SOFTNESS: f32 = 0.05;

/// Rank weight of each candidate (sorted by detour) for a budget of `tests`
/// edges: 1 inside the budget, 0 beyond it, continuous in between. A
/// candidate's soft rank is the mass (`reach * window`) of the candidates
/// before it, those within `RANK_SOFTNESS * max` of its detour counting
/// partly, so a candidate leaving the budget (another overtaking it, or a
/// candidate ahead gaining mass) fades out instead of dropping. Stops after
/// `2 * tests` candidates (a hard cap only reached in dense clusters).
fn rank_weights(found: &[Candidate], tests: usize, max: f32) -> Vec<f32> {
    let eps = RANK_SOFTNESS * max;
    let mass = |c: &Candidate| c.reach * window(c.delta, max);
    let budget = tests as f32;
    let mut weights = Vec::new();
    for (i, c) in found.iter().enumerate() {
        if weights.len() >= 2 * tests {
            break;
        }
        let mut rank = 0.0;
        for (j, o) in found.iter().enumerate() {
            if o.delta > c.delta + 0.5 * eps {
                break;
            }
            if j != i {
                rank += mass(o) * (0.5 + (c.delta - o.delta) / eps).clamp(0.0, 1.0);
            }
        }
        let weight = (budget - rank).clamp(0.0, 1.0);
        if weight == 0.0 && rank >= budget + 1.0 {
            break;
        }
        weights.push(weight);
    }
    weights
}

/// The usable edges of `segment` (`depth >= 1`), with their legs evaluated
/// one level down.
fn edge_terms(
    world: &AcousticWorld,
    segment: Segment,
    depth: usize,
    settings: &DiffractionSettings,
) -> Vec<EdgeTerm> {
    let max = settings.max_detour_m;
    let tests = MAX_DIFFRACTION_TESTS[MAX_DIFFRACTION_TESTS.len() - depth];
    let found = candidates(world, segment.a, segment.b, max);
    let ranks = rank_weights(&found, tests, max);
    let mut terms = Vec::new();
    for (c, &rank) in found.iter().zip(&ranks) {
        if rank == 0.0 {
            continue;
        }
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
        let first = segment_energy(
            world,
            leg(segment.a, segment.a_on_edge, c.point, true),
            depth - 1,
            settings,
        );
        let second = segment_energy(
            world,
            leg(c.point, true, segment.b, segment.b_on_edge),
            depth - 1,
            settings,
        );
        let legs: BandGains = std::array::from_fn(|i| first[i] * second[i]);
        let weight = window(c.delta, max) * rank * c.reach;
        // Blocked legs still count in view: such an edge near grazing
        // attenuates the direct sound (`f = r`), which is what meets the
        // shadow side (0) at its boundary.
        if weight > 0.0 {
            terms.push(EdgeTerm {
                delta: c.delta,
                weight,
                transmission: c.edge.transmission,
                legs,
                point: c.point,
                edge: c.edge,
            });
        }
    }
    terms
}

/// Shadow-side energy: the larger of `base` (sound through the occluder)
/// and each edge's `w g L`.
fn shadow_energy(terms: &[EdgeTerm], base: BandGains, c: f32) -> BandGains {
    let mut energy = base;
    for t in terms {
        let g = edge_energy(t.delta, true, &t.transmission, c);
        for b in 0..BANDS {
            energy[b] = energy[b].max(t.weight * g[b] * t.legs[b]);
        }
    }
    energy
}

/// In-view energy: the smallest `1 - w (1 - f)` over the edges (1 without).
fn clear_energy(terms: &[EdgeTerm], c: f32) -> BandGains {
    let mut energy: BandGains = [1.0; BANDS];
    for t in terms {
        let g = edge_energy(t.delta, false, &t.transmission, c);
        for b in 0..BANDS {
            let f = lit_energy(g[b], t.legs[b], t.transmission[b]);
            energy[b] = energy[b].min(1.0 - t.weight * (1.0 - f));
        }
    }
    energy
}

/// Energy per band arriving over `segment` with up to `depth` diffracting
/// edges, by the rule of the module documentation (a hard shadow test of the
/// segment itself chooses the formula).
fn segment_energy(
    world: &AcousticWorld,
    segment: Segment,
    depth: usize,
    settings: &DiffractionSettings,
) -> BandGains {
    let (blocked, through) = segment.trace(world);
    if depth == 0 {
        return if blocked { through } else { [1.0; BANDS] };
    }
    let terms = edge_terms(world, segment, depth, settings);
    if blocked {
        shadow_energy(&terms, through, settings.speed_of_sound)
    } else {
        clear_energy(&terms, settings.speed_of_sound)
    }
}

/// Visible fraction of a disc cut by a straight line at signed distance `x`
/// radii from its centre (positive: the centre is on the visible side).
fn disc_coverage(x: f32) -> f32 {
    let x = x.clamp(-1.0, 1.0);
    1.0 - (x.acos() - x * (1.0 - x * x).sqrt()) / std::f32::consts::PI
}

/// Projections below this (sine of the angle between a face and the shadow
/// plane) fade an edge out of the geometric visible fraction.
const SILHOUETTE_FADE: f32 = 0.1;

/// Continuous visible fraction of the source sphere from the edges' shadow
/// planes, and its weight. Each edge contributes the disc coverage of the lit
/// side of its shadow plane (through the listener and the edge) at the
/// plane's distance `x` from the source (in radii), weighted by its term
/// weight and by how clearly it is a silhouette seen from the listener
/// (together its clarity), and by `clamp(3 - |x|, 0, 1)`. The fractions
/// multiply (independent occluders). The weight is the largest
/// `clarity * clamp(2 - |x|, 0, 1)`: 1 while a clear silhouette's plane cuts
/// the source sphere, 0 once every plane is two radii away.
fn edge_visibility(terms: &[EdgeTerm], source: Vec3, listener: Vec3, radius: f32) -> (f32, f32) {
    if radius <= 0.0 {
        return (1.0, 0.0);
    }
    let (mut visible, mut weight) = (1.0f32, 0.0f32);
    for t in terms {
        let Some(u) = math::normalize(math::sub(t.edge.b, t.edge.a)) else {
            continue;
        };
        let Some(n) = math::normalize(math::cross(u, math::sub(t.point, listener))) else {
            continue;
        };
        let [f1, f2] = t.edge.faces;
        let (d1, d2) = (math::dot(f1, n), math::dot(f2, n));
        let side = (d1 + d2).signum();
        let mut silhouette = ((d1 + d2).abs() / SILHOUETTE_FADE).clamp(0.0, 1.0);
        if f2 != [0.0; 3] {
            // Seen from the listener between its faces the edge is no
            // silhouette (the solid lies on both sides of the plane).
            silhouette *= (1.0 + (d1 * side).min(d2 * side) / SILHOUETTE_FADE).clamp(0.0, 1.0);
        }
        let x = -side * math::dot(math::sub(source, t.point), n) / radius;
        let clarity = t.weight * silhouette;
        // The edge's factor keeps its full coverage out to two radii, where
        // the coverage is already 0 or 1 and agrees with the rays, and fades
        // to no effect by three; the blend weight fades from one radius to
        // two. Fading the factor over the same span as the weight would pull
        // a dark-side edge towards "visible" while it still has weight (a lit
        // bump of `w (1 - w)` in the shadow).
        let factor = clarity * (3.0 - x.abs()).clamp(0.0, 1.0);
        if factor > 0.0 {
            visible *= 1.0 - factor * (1.0 - disc_coverage(x));
            weight = weight.max(clarity * (2.0 - x.abs()).clamp(0.0, 1.0));
        }
    }
    (visible, weight)
}

/// Replaces the direct gains of `direct` (from [`crate::direct::direct_path`]
/// for a source of `radius_m`) with the diffraction model of the module
/// documentation (paths around up to two edges), blended by the visible
/// fraction `v` of the source sphere: `E = v E_clear + (1 - v) E_shadow`,
/// where the shadow side's base is the mean transmission of the blocked
/// occlusion rays. Near an edge's shadow plane `v` comes from the edge
/// geometry (continuous); elsewhere it is the counted fraction of
/// `direct`, which only changes at smooth occluders. Without edges this is
/// exactly the volumetric result. The visible fraction, distance and
/// direction of `direct` are kept.
#[must_use]
pub fn diffract_direct(
    world: &AcousticWorld,
    listener: &ListenerFrame,
    source: Vec3,
    radius_m: f32,
    direct: DirectPath,
    settings: &DiffractionSettings,
) -> DirectPath {
    let segment = Segment {
        a: source,
        b: listener.position,
        a_on_edge: false,
        b_on_edge: false,
    };
    let terms = edge_terms(world, segment, MAX_DIFFRACTION_TESTS.len(), settings);
    let visible = direct.visible_fraction.clamp(0.0, 1.0);
    // Volumetric energy is `v + (1 - v) mean(T)`; recover `mean(T)`.
    let through: BandGains = std::array::from_fn(|b| {
        let volumetric = direct.gains[b] * direct.gains[b];
        if visible < 1.0 {
            ((volumetric - visible) / (1.0 - visible)).clamp(0.0, 1.0)
        } else {
            0.0
        }
    });
    let c = settings.speed_of_sound;
    let clear = clear_energy(&terms, c);
    let shadow = shadow_energy(&terms, through, c);
    let (geometric, weight) = edge_visibility(&terms, source, listener.position, radius_m);
    let blend = visible + weight * (geometric - visible);
    DirectPath {
        gains: std::array::from_fn(|b| {
            let e = blend * clear[b] + (1.0 - blend) * shadow[b];
            e.clamp(0.0, 1.0).sqrt()
        }),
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
        let (p, reach) = detour_point(
            [0.0, 0.0, -5.0],
            [0.0, 0.0, 5.0],
            [-1.0, -1.0, 0.0],
            [1.0, -3.0, 2.0],
        )
        .unwrap();
        // Radial distances sqrt(2) and sqrt(10): t = (0 * r_l + 2 * r_s) / (r_s + r_l).
        let (rs, rl) = (2f32.sqrt(), 10f32.sqrt());
        assert!((p[2] - 2.0 * rs / (rs + rl)).abs() < 1e-5, "{p:?}");
        assert_eq!(reach, 1.0);
        // Clamped to the segment.
        let (q, reach) = detour_point(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 5.0],
            [-1.0, 0.0, 5.0],
        )
        .unwrap();
        assert_eq!(q, [0.0, 0.0, 1.0]);
        assert_eq!(reach, 0.0, "the line minimum is four lengths past the end");
        let (_, half) = detour_point(
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.5],
            [-1.0, 0.0, 1.5],
        )
        .unwrap();
        assert!((half - 0.5).abs() < 1e-5, "{half}");
    }

    #[test]
    fn rank_weights_fade_a_candidate_out_of_the_budget() {
        let edge = Edge {
            a: [0.0; 3],
            b: [0.0, 0.0, 1.0],
            faces: [[1.0, 0.0, 0.0], [0.0; 3]],
            transmission: [0.0; BANDS],
        };
        let at = |delta: f32| Candidate {
            delta,
            reach: 1.0,
            point: [0.0; 3],
            edge,
        };
        // Budget 2 of three candidates; the third moves from far behind to
        // ahead of the second. Every weight changes continuously and the
        // total weight never exceeds the budget by more than the soft part.
        let mut prev: Option<[f32; 3]> = None;
        let mut x = 0.9f32;
        while x > 0.05 {
            let mut found = vec![at(0.1), at(0.5), at(x)];
            found.sort_by(|p, q| p.delta.total_cmp(&q.delta));
            let w = rank_weights(&found, 2, 10.0);
            let mut by_delta = [0.0; 3];
            for (c, w) in found.iter().zip(w.iter().chain(std::iter::repeat(&0.0))) {
                let k = if c.delta == 0.1 {
                    0
                } else if c.delta == 0.5 {
                    1
                } else {
                    2
                };
                by_delta[k] = *w;
            }
            if let Some(p) = prev {
                for k in 0..3 {
                    assert!(
                        (by_delta[k] - p[k]).abs() < 0.01,
                        "{x}: {by_delta:?} after {p:?}"
                    );
                }
            }
            prev = Some(by_delta);
            x -= 0.0005;
        }
        // Far apart the cut is hard: the first two only.
        assert_eq!(
            rank_weights(&[at(0.1), at(2.0), at(4.0)], 2, 10.0)[..2],
            [1.0, 1.0]
        );
        assert_eq!(
            rank_weights(&[at(0.1), at(2.0), at(4.0)], 2, 10.0)
                .get(2)
                .copied()
                .unwrap_or(0.0),
            0.0
        );
    }

    #[test]
    fn the_window_tapers_to_zero_at_the_limit() {
        assert_eq!(window(1.0, 10.0), 1.0);
        assert!((window(7.5, 10.0) - 0.5).abs() < 1e-6);
        assert_eq!(window(10.0, 10.0), 0.0);
    }
}
