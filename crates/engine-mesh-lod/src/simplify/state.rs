//! Mutable mesh state and edge-collapse evaluation for [`super::simplify`].

use std::cmp::Ordering;

use glam::{DVec2, DVec3};

use super::quadric::Quadric;

/// Smallest accepted ratio of triangle double-area to squared longest edge.
const SLIVER_RATIO: f64 = 1e-5;

/// One candidate edge collapse.
#[derive(Clone, Copy)]
pub(super) struct Collapse {
    pub(super) keep: u32,
    pub(super) remove: u32,
    pub(super) pos: DVec3,
    /// Interpolation parameter from `keep` (0) to `remove` (1) for attributes.
    pub(super) t: f64,
    /// Pure geometric quadric error (squared length).
    pub(super) geo: f64,
    /// Ordering cost: geometric error plus attribute penalties.
    pub(super) total: f64,
}

/// A collapse queued with the vertex versions it was evaluated against.
pub(super) struct HeapEntry {
    pub(super) collapse: Collapse,
    pub(super) ver_keep: u32,
    pub(super) ver_remove: u32,
}

impl PartialEq for HeapEntry {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for HeapEntry {}
impl PartialOrd for HeapEntry {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeapEntry {
    /// Reversed so that `BinaryHeap` pops the cheapest, lowest-index edge first.
    fn cmp(&self, other: &Self) -> Ordering {
        other
            .collapse
            .total
            .total_cmp(&self.collapse.total)
            .then_with(|| other.collapse.keep.cmp(&self.collapse.keep))
            .then_with(|| other.collapse.remove.cmp(&self.collapse.remove))
    }
}

/// Working copy of the welded mesh during simplification.
pub(super) struct State {
    pub(super) pos: Vec<DVec3>,
    pub(super) normals: Option<Vec<DVec3>>,
    pub(super) uvs: Option<Vec<DVec2>>,
    pub(super) quadric: Vec<Quadric>,
    pub(super) tris: Vec<[u32; 3]>,
    pub(super) tri_alive: Vec<bool>,
    pub(super) vert_tris: Vec<Vec<u32>>,
    pub(super) vert_alive: Vec<bool>,
    pub(super) boundary: Vec<bool>,
    pub(super) locked: Vec<bool>,
    pub(super) version: Vec<u32>,
    pub(super) live_tris: usize,
    pub(super) normal_weight: f64,
    pub(super) uv_weight: f64,
}

/// Cross product of a triangle's edges: normal times double area.
pub(super) fn tri_cross(p: [DVec3; 3]) -> DVec3 {
    (p[1] - p[0]).cross(p[2] - p[0])
}

impl State {
    pub(super) fn neighbors(&self, v: u32) -> Vec<u32> {
        let mut out = Vec::new();
        for &t in &self.vert_tris[v as usize] {
            for &c in &self.tris[t as usize] {
                if c != v {
                    out.push(c);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

    fn link_ok(&self, a: u32, b: u32, shared: usize, closed: bool) -> bool {
        let na = self.neighbors(a);
        let nb = self.neighbors(b);
        let common = na.iter().filter(|v| nb.binary_search(v).is_ok()).count();
        if common != shared {
            return false;
        }
        // Union of both stars including a and b: forbid collapsing a minimal
        // tetrahedron or single triangle into a degenerate sheet.
        let mut union: Vec<u32> = na.iter().chain(nb.iter()).copied().collect();
        union.push(a);
        union.push(b);
        union.sort_unstable();
        union.dedup();
        union.len() > if closed { 4 } else { 3 }
    }

    fn corner_pos(&self, c: u32, a: u32, b: u32, p: DVec3) -> DVec3 {
        if c == a || c == b {
            p
        } else {
            self.pos[c as usize]
        }
    }

    /// Rejects collapses that flip or degenerate any surviving triangle.
    fn collapse_valid(&self, a: u32, b: u32, p: DVec3) -> bool {
        for v in [a, b] {
            for &t in &self.vert_tris[v as usize] {
                let tri = self.tris[t as usize];
                if tri.contains(&a) && tri.contains(&b) {
                    continue;
                }
                let old = tri_cross(tri.map(|c| self.pos[c as usize]));
                let new_pts = tri.map(|c| self.corner_pos(c, a, b, p));
                let new = tri_cross(new_pts);
                let old_len = old.length();
                let new_len = new.length();
                if old_len <= 0.0 {
                    continue; // already degenerate input, nothing to preserve
                }
                if new.dot(old) <= 0.05 * old_len * new_len {
                    return false;
                }
                let longest = (new_pts[1] - new_pts[0])
                    .length_squared()
                    .max((new_pts[2] - new_pts[1]).length_squared())
                    .max((new_pts[0] - new_pts[2]).length_squared());
                if new_len < SLIVER_RATIO * longest {
                    return false;
                }
            }
        }
        true
    }

    fn mean_area(&self, a: u32, b: u32) -> f64 {
        let mut sum = 0.0;
        let mut n = 0usize;
        for v in [a, b] {
            for &t in &self.vert_tris[v as usize] {
                let tri = self.tris[t as usize];
                if v == b && tri.contains(&a) {
                    continue;
                }
                sum += 0.5 * tri_cross(tri.map(|c| self.pos[c as usize])).length();
                n += 1;
            }
        }
        if n == 0 { 0.0 } else { sum / n as f64 }
    }

    pub(super) fn evaluate(&self, a: u32, b: u32) -> Option<Collapse> {
        let (ai, bi) = (a as usize, b as usize);
        let (la, lb) = (self.locked[ai], self.locked[bi]);
        if la && lb {
            return None;
        }
        let shared = self.vert_tris[ai]
            .iter()
            .filter(|&&t| self.tris[t as usize].contains(&b))
            .count();
        if shared == 0 || shared > 2 {
            return None;
        }
        let (ba, bb) = (self.boundary[ai], self.boundary[bi]);
        if ba && bb && shared != 1 {
            return None; // chord between boundary vertices would pinch the mesh
        }
        if !self.link_ok(a, b, shared, !ba && !bb) {
            return None;
        }
        let (pa, pb) = (self.pos[ai], self.pos[bi]);
        let mid = (pa + pb) * 0.5;
        let q = Quadric::sum(&self.quadric[ai], &self.quadric[bi]);

        let mut candidates: Vec<(DVec3, f64)> = Vec::with_capacity(4);
        if la {
            candidates.push((pa, 0.0));
        } else if lb {
            candidates.push((pb, 1.0));
        } else if ba && bb {
            candidates.extend([(pa, 0.0), (pb, 1.0), (mid, 0.5)]);
        } else if ba {
            candidates.push((pa, 0.0));
        } else if bb {
            candidates.push((pb, 1.0));
        } else {
            candidates.extend([(pa, 0.0), (pb, 1.0), (mid, 0.5)]);
            if let Some(opt) = q.optimal() {
                let reach = (pb - pa).length() * 3.0;
                if (opt - mid).length() <= reach {
                    let ab = pb - pa;
                    let len2 = ab.length_squared();
                    let t = if len2 > 0.0 {
                        ((opt - pa).dot(ab) / len2).clamp(0.0, 1.0)
                    } else {
                        0.5
                    };
                    candidates.push((opt, t));
                }
            }
        }
        let mut scored: Vec<(f64, usize)> = candidates
            .iter()
            .enumerate()
            .map(|(i, (p, _))| (q.eval(*p), i))
            .collect();
        scored.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
        let (geo, idx) = scored
            .into_iter()
            .find(|&(_, i)| self.collapse_valid(a, b, candidates[i].0))?;
        let (pos, t) = candidates[idx];

        let mut penalty = 0.0;
        let area = self.mean_area(a, b);
        if let Some(n) = &self.normals {
            penalty += self.normal_weight * 0.5 * (1.0 - n[ai].dot(n[bi])).max(0.0);
        }
        if let Some(uv) = &self.uvs {
            penalty += self.uv_weight * uv[ai].distance_squared(uv[bi]);
        }
        Some(Collapse {
            keep: a,
            remove: b,
            pos,
            t,
            geo,
            total: geo + penalty * area,
        })
    }

    /// Applies the collapse and returns the number of triangles removed.
    pub(super) fn apply(&mut self, c: &Collapse) -> usize {
        let (a, b) = (c.keep, c.remove);
        let mut killed = 0;
        let b_tris = std::mem::take(&mut self.vert_tris[b as usize]);
        for t in b_tris {
            if !self.tri_alive[t as usize] {
                continue;
            }
            let tri = self.tris[t as usize];
            if tri.contains(&a) {
                self.tri_alive[t as usize] = false;
                killed += 1;
                for v in tri {
                    self.vert_tris[v as usize].retain(|&x| x != t);
                }
            } else {
                for corner in &mut self.tris[t as usize] {
                    if *corner == b {
                        *corner = a;
                    }
                }
                self.vert_tris[a as usize].push(t);
            }
        }
        let (ai, bi) = (a as usize, b as usize);
        if let Some(n) = &mut self.normals {
            let blended = n[ai] * (1.0 - c.t) + n[bi] * c.t;
            n[ai] = if blended.length_squared() > 1e-18 {
                blended.normalize()
            } else {
                n[ai]
            };
        }
        if let Some(uv) = &mut self.uvs {
            uv[ai] = uv[ai] * (1.0 - c.t) + uv[bi] * c.t;
        }
        self.pos[ai] = c.pos;
        let qb = self.quadric[bi];
        self.quadric[ai].add(&qb);
        self.boundary[ai] |= self.boundary[bi];
        self.locked[ai] |= self.locked[bi];
        self.vert_alive[bi] = false;
        self.version[bi] += 1;
        self.live_tris -= killed;
        killed
    }
}
