//! Quadric-error-metric edge-collapse simplification (Garland-Heckbert) with
//! attribute-aware costs, boundary and seam preservation, and flip rejection.

mod quadric;
mod state;

use std::collections::{BinaryHeap, HashMap};

use glam::{DVec3, Vec2, Vec3};

use crate::distance::mesh_error;
use crate::error::{MeshLodError, Result};
use crate::mesh::MeshData;
use quadric::Quadric;
use state::{HeapEntry, State, tri_cross};

/// Controls for [`simplify`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SimplifyOptions {
    /// Stop once at most this many triangles remain (must be >= 1).
    pub target_triangles: Option<usize>,
    /// Never perform a collapse whose quadric error (object units) exceeds this.
    pub max_error: Option<f32>,
    /// Weight of the normal-deviation penalty, relative to local surface area.
    pub normal_weight: f32,
    /// Weight of the UV-distance penalty, relative to local surface area.
    pub uv_weight: f32,
    /// Weight of the boundary-preserving quadric planes.
    pub boundary_weight: f32,
    /// Forbid any collapse touching an open-boundary vertex.
    pub lock_boundary: bool,
}

impl Default for SimplifyOptions {
    fn default() -> Self {
        Self {
            target_triangles: None,
            max_error: None,
            normal_weight: 1.0,
            uv_weight: 1.0,
            boundary_weight: 1000.0,
            lock_boundary: false,
        }
    }
}

impl SimplifyOptions {
    /// Options that simplify down to `count` triangles.
    #[must_use]
    pub fn to_triangle_count(count: usize) -> Self {
        Self {
            target_triangles: Some(count),
            ..Self::default()
        }
    }

    /// Options that simplify as far as possible within `error` object units.
    #[must_use]
    pub fn to_max_error(error: f32) -> Self {
        Self {
            max_error: Some(error),
            ..Self::default()
        }
    }

    fn validate(&self) -> Result<()> {
        if self.target_triangles.is_none() && self.max_error.is_none() {
            return Err(MeshLodError::invalid(
                "set target_triangles and/or max_error",
            ));
        }
        if self.target_triangles == Some(0) {
            return Err(MeshLodError::invalid("target_triangles must be >= 1"));
        }
        if let Some(e) = self.max_error
            && !(e.is_finite() && e >= 0.0)
        {
            return Err(MeshLodError::invalid("max_error must be finite and >= 0"));
        }
        for (name, w) in [
            ("normal_weight", self.normal_weight),
            ("uv_weight", self.uv_weight),
            ("boundary_weight", self.boundary_weight),
        ] {
            if !(w.is_finite() && w >= 0.0) {
                return Err(MeshLodError::invalid(format!(
                    "{name} must be finite and >= 0"
                )));
            }
        }
        Ok(())
    }
}

/// Outcome of [`simplify`].
#[derive(Debug, Clone, PartialEq)]
pub struct SimplifyResult {
    /// The simplified mesh (compacted, unreferenced vertices removed).
    pub mesh: MeshData,
    /// Approximate symmetric Hausdorff distance to the input, in object units
    /// (see [`mesh_error`]).
    pub achieved_error: f32,
    /// Triangles in the input.
    pub original_triangles: usize,
    /// Triangles in the output.
    pub final_triangles: usize,
    /// `true` when the triangle target (if any) was reached.
    pub reached_target: bool,
}

/// Bit pattern of `f` with the sign of zero ignored, for exact welding.
fn bits(f: f32) -> u32 {
    (f + 0.0).to_bits()
}

/// Input vertices welded by bit-identical position, normal and UV.
struct Welded {
    /// Source vertex of each welded vertex.
    src_of: Vec<usize>,
    /// Non-degenerate triangles over welded vertices.
    tris: Vec<[u32; 3]>,
}

impl Welded {
    /// Welds bit-identical vertices (sign of zero ignored) and drops degenerate triangles.
    fn new(mesh: &MeshData) -> Self {
        let mut remap = vec![0u32; mesh.positions.len()];
        let mut weld: HashMap<[u32; 8], u32> = HashMap::new();
        let mut src_of: Vec<usize> = Vec::new();
        for (i, p) in mesh.positions.iter().enumerate() {
            let n = mesh.normals.as_ref().map_or(Vec3::ZERO, |n| n[i]);
            let uv = mesh.uvs.as_ref().map_or(Vec2::ZERO, |u| u[i]);
            let key = [
                bits(p.x),
                bits(p.y),
                bits(p.z),
                bits(n.x),
                bits(n.y),
                bits(n.z),
                bits(uv.x),
                bits(uv.y),
            ];
            let next = src_of.len() as u32;
            let id = *weld.entry(key).or_insert_with(|| {
                src_of.push(i);
                next
            });
            remap[i] = id;
        }
        let tris = mesh
            .indices
            .as_chunks::<3>()
            .0
            .iter()
            .map(|t| {
                [
                    remap[t[0] as usize],
                    remap[t[1] as usize],
                    remap[t[2] as usize],
                ]
            })
            .filter(|t| t[0] != t[1] && t[1] != t[2] && t[0] != t[2])
            .collect();
        Self { src_of, tris }
    }
}

/// Sum of the face-plane quadrics of every triangle touching each vertex.
fn plane_quadrics(tris: &[[u32; 3]], pos: &[DVec3]) -> Vec<Quadric> {
    let mut quadric = vec![Quadric::default(); pos.len()];
    for tri in tris {
        let n = tri_cross(tri.map(|c| pos[c as usize]));
        let len = n.length();
        if len <= 0.0 {
            continue;
        }
        let n = n / len;
        let d = -n.dot(pos[tri[0] as usize]);
        let q = Quadric::from_plane(n, d, 1.0);
        for &v in tri {
            quadric[v as usize].add(&q);
        }
    }
    quadric
}

/// Edge classification: open-boundary and non-manifold vertices plus every unique edge.
struct Edges {
    boundary: Vec<bool>,
    locked: Vec<bool>,
    unique: Vec<(u32, u32)>,
}

/// Finds boundary and non-manifold edges, adding boundary-preserving planes to `quadric`.
fn classify_edges(
    tris: &[[u32; 3]],
    pos: &[DVec3],
    boundary_weight: f32,
    quadric: &mut [Quadric],
) -> Edges {
    let nv = pos.len();
    // Edge table: (min, max, tri) sorted, grouped to find boundary / non-manifold edges.
    let mut edges: Vec<(u32, u32, u32)> = Vec::with_capacity(tris.len() * 3);
    for (t, tri) in tris.iter().enumerate() {
        for k in 0..3 {
            let (u, v) = (tri[k], tri[(k + 1) % 3]);
            edges.push((u.min(v), u.max(v), t as u32));
        }
    }
    edges.sort_unstable();

    let mut out = Edges {
        boundary: vec![false; nv],
        locked: vec![false; nv],
        unique: Vec::new(),
    };
    let mut i = 0;
    while i < edges.len() {
        let (u, v, _) = edges[i];
        let mut j = i;
        while j < edges.len() && edges[j].0 == u && edges[j].1 == v {
            j += 1;
        }
        out.unique.push((u, v));
        match j - i {
            1 => {
                out.boundary[u as usize] = true;
                out.boundary[v as usize] = true;
                let tri = tris[edges[i].2 as usize];
                let n = tri_cross(tri.map(|c| pos[c as usize])).normalize_or_zero();
                let e = pos[v as usize] - pos[u as usize];
                let m = e.cross(n).normalize_or_zero();
                if m != DVec3::ZERO {
                    let d = -m.dot(pos[u as usize]);
                    let q = Quadric::from_plane(m, d, f64::from(boundary_weight));
                    quadric[u as usize].add(&q);
                    quadric[v as usize].add(&q);
                }
            }
            2 => {}
            _ => {
                out.locked[u as usize] = true;
                out.locked[v as usize] = true;
            }
        }
        i = j;
    }
    out
}

/// Locks seam vertices: referenced vertices that share a position with another vertex.
fn lock_seams(mesh: &MeshData, welded: &Welded, locked: &mut [bool]) {
    let nv = welded.src_of.len();
    let mut referenced = vec![false; nv];
    for tri in &welded.tris {
        for &v in tri {
            referenced[v as usize] = true;
        }
    }
    let mut position_count: HashMap<[u32; 3], u32> = HashMap::new();
    let pkey = |v: usize| {
        let p = mesh.positions[welded.src_of[v]];
        [bits(p.x), bits(p.y), bits(p.z)]
    };
    for v in (0..nv).filter(|&v| referenced[v]) {
        *position_count.entry(pkey(v)).or_insert(0) += 1;
    }
    for v in (0..nv).filter(|&v| referenced[v]) {
        if position_count.get(&pkey(v)).is_some_and(|&count| count > 1) {
            locked[v] = true;
        }
    }
}

/// Builds the working state (positions relative to `center`) and the unique edge list.
fn build_state(
    mesh: &MeshData,
    welded: Welded,
    center: DVec3,
    options: &SimplifyOptions,
) -> (State, Vec<(u32, u32)>) {
    let nv = welded.src_of.len();
    let src_of = &welded.src_of;
    let pos: Vec<DVec3> = src_of
        .iter()
        .map(|&i| mesh.positions[i].as_dvec3() - center)
        .collect();
    let normals = mesh.normals.as_ref().map(|n| {
        src_of
            .iter()
            .map(|&i| n[i].as_dvec3().normalize_or_zero())
            .collect::<Vec<_>>()
    });
    let uvs = mesh
        .uvs
        .as_ref()
        .map(|u| src_of.iter().map(|&i| u[i].as_dvec2()).collect::<Vec<_>>());

    let mut vert_tris = vec![Vec::new(); nv];
    for (t, tri) in welded.tris.iter().enumerate() {
        for &v in tri {
            vert_tris[v as usize].push(t as u32);
        }
    }
    let mut quadric = plane_quadrics(&welded.tris, &pos);
    let Edges {
        boundary,
        mut locked,
        unique,
    } = classify_edges(&welded.tris, &pos, options.boundary_weight, &mut quadric);
    lock_seams(mesh, &welded, &mut locked);
    if options.lock_boundary {
        for v in 0..nv {
            if boundary[v] {
                locked[v] = true;
            }
        }
    }

    let tris = welded.tris;
    let state = State {
        pos,
        normals,
        uvs,
        quadric,
        tri_alive: vec![true; tris.len()],
        live_tris: tris.len(),
        tris,
        vert_tris,
        vert_alive: vec![true; nv],
        boundary,
        locked,
        version: vec![0; nv],
        normal_weight: f64::from(options.normal_weight),
        uv_weight: f64::from(options.uv_weight),
    };
    (state, unique)
}

/// Collapses the cheapest valid edges until the target or error bound stops it.
fn collapse_edges(state: &mut State, unique_edges: &[(u32, u32)], options: &SimplifyOptions) {
    let max_geo = options
        .max_error
        .map(|e| f64::from(e) * f64::from(e))
        .unwrap_or(f64::INFINITY);
    let target = options.target_triangles.unwrap_or(0);

    let mut heap = BinaryHeap::new();
    for &(u, v) in unique_edges {
        if let Some(c) = state.evaluate(u, v) {
            heap.push(HeapEntry {
                collapse: c,
                ver_keep: 0,
                ver_remove: 0,
            });
        }
    }

    while state.live_tris > target {
        let Some(entry) = heap.pop() else { break };
        let c = entry.collapse;
        let (a, b) = (c.keep as usize, c.remove as usize);
        if !state.vert_alive[a]
            || !state.vert_alive[b]
            || state.version[a] != entry.ver_keep
            || state.version[b] != entry.ver_remove
            || c.geo > max_geo
        {
            continue;
        }
        state.apply(&c);

        // Refresh every edge whose validity or cost could have changed.
        let mut ring = state.neighbors(c.keep);
        ring.push(c.keep);
        ring.sort_unstable();
        ring.dedup();
        for &v in &ring {
            state.version[v as usize] += 1;
        }
        let mut refresh: Vec<(u32, u32)> = Vec::new();
        for &v in &ring {
            for w in state.neighbors(v) {
                refresh.push((v.min(w), v.max(w)));
            }
        }
        refresh.sort_unstable();
        refresh.dedup();
        for (u, v) in refresh {
            if let Some(nc) = state.evaluate(u, v) {
                heap.push(HeapEntry {
                    ver_keep: state.version[nc.keep as usize],
                    ver_remove: state.version[nc.remove as usize],
                    collapse: nc,
                });
            }
        }
    }
}

/// Compacts the surviving triangles in triangle order (deterministic).
fn compact(state: &State, center: DVec3) -> MeshData {
    let mut new_id = vec![u32::MAX; state.pos.len()];
    let mut out = MeshData::default();
    let mut out_normals = state.normals.as_ref().map(|_| Vec::new());
    let mut out_uvs = state.uvs.as_ref().map(|_| Vec::new());
    for (t, tri) in state.tris.iter().enumerate() {
        if !state.tri_alive[t] {
            continue;
        }
        for &v in tri {
            let vi = v as usize;
            if new_id[vi] == u32::MAX {
                new_id[vi] = out.positions.len() as u32;
                out.positions.push((state.pos[vi] + center).as_vec3());
                if let (Some(dst), Some(src)) = (out_normals.as_mut(), state.normals.as_ref()) {
                    dst.push(src[vi].as_vec3());
                }
                if let (Some(dst), Some(src)) = (out_uvs.as_mut(), state.uvs.as_ref()) {
                    dst.push(src[vi].as_vec2());
                }
            }
            out.indices.push(new_id[vi]);
        }
    }
    out.normals = out_normals;
    out.uvs = out_uvs;
    out
}

/// Simplifies `mesh` with quadric edge collapse.
///
/// Guarantees: output triangles never flip relative to their pre-collapse
/// orientation, none are degenerate, open boundaries stay on the boundary,
/// attribute-seam vertices (same position, different normal/UV) are never
/// removed, and identical input gives identical output.
///
/// # Errors
///
/// * Any error of [`MeshData::validate`] for `mesh`.
/// * [`MeshLodError::InvalidOption`] when `options` sets neither `target_triangles`
///   nor `max_error`, sets `target_triangles` to 0, or has a negative or non-finite
///   `max_error` or weight.
/// * [`MeshLodError::EmptyMesh`] when every triangle is degenerate once bit-identical
///   vertices are welded.
pub fn simplify(mesh: &MeshData, options: &SimplifyOptions) -> Result<SimplifyResult> {
    mesh.validate()?;
    options.validate()?;
    let original_triangles = mesh.triangle_count();

    let welded = Welded::new(mesh);
    if welded.tris.is_empty() {
        return Err(MeshLodError::EmptyMesh);
    }
    // Work relative to the bounding-box centre for numerical robustness.
    let center = mesh.bounds().map_or(Vec3::ZERO, |b| b.center()).as_dvec3();
    let (mut state, unique_edges) = build_state(mesh, welded, center, options);
    collapse_edges(&mut state, &unique_edges, options);
    let out = compact(&state, center);

    let final_triangles = out.triangle_count();
    let achieved_error = mesh_error(mesh, &out)?;
    Ok(SimplifyResult {
        achieved_error,
        original_triangles,
        final_triangles,
        reached_target: options
            .target_triangles
            .is_none_or(|t| final_triangles <= t),
        mesh: out,
    })
}
