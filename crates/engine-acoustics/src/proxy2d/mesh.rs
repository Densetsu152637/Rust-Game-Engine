//! Extrusion of the footprint outlines and the enclosure into triangle meshes.

use super::P2;
use crate::{AcousticMesh, Footprint, MaterialId, Mobility, Proxy2DSettings, ProxyPlane};

pub(super) struct MeshParts {
    positions: Vec<[f32; 3]>,
    pub(super) triangles: Vec<[u32; 3]>,
    materials: Vec<MaterialId>,
}
impl MeshParts {
    pub(super) fn new() -> Self {
        Self {
            positions: Vec::new(),
            triangles: Vec::new(),
            materials: Vec::new(),
        }
    }
    pub(super) fn quad(&mut self, q: [[f32; 3]; 4], m: MaterialId) {
        let base = self.positions.len() as u32;
        self.positions.extend(q);
        self.triangles.push([base, base + 1, base + 2]);
        self.triangles.push([base, base + 2, base + 3]);
        self.materials.extend([m, m]);
    }
    fn fan(&mut self, ring: &[[f32; 3]], m: MaterialId) {
        let base = self.positions.len() as u32;
        self.positions.extend_from_slice(ring);
        for i in 1..ring.len() as u32 - 1 {
            self.triangles.push([base, base + i, base + i + 1]);
            self.materials.push(m);
        }
    }
    pub(super) fn into_mesh(self) -> AcousticMesh {
        AcousticMesh {
            positions: self.positions,
            triangles: self.triangles,
            materials: self.materials,
        }
    }
}

pub(super) struct Extrusion {
    plane: ProxyPlane,
    pub(super) w0: f32,
    pub(super) w1: f32,
    cap_low: bool,
    cap_high: bool,
}
impl Extrusion {
    /// A 2D acoustic point at extrusion coordinate `w`.
    fn lift(&self, p: P2, w: f32) -> [f32; 3] {
        let (x, y) = (p[0] as f32, p[1] as f32);
        match self.plane {
            ProxyPlane::SideView => [x, y, w],
            ProxyPlane::TopDown => [x, w, -y],
        }
    }
    pub(super) fn wall(&self, parts: &mut MeshParts, a: P2, b: P2, m: MaterialId) {
        parts.quad(
            [
                self.lift(a, self.w0),
                self.lift(b, self.w0),
                self.lift(b, self.w1),
                self.lift(a, self.w1),
            ],
            m,
        );
    }
    pub(super) fn prism(&self, parts: &mut MeshParts, pts: &[P2], m: MaterialId) {
        for k in 0..pts.len() {
            self.wall(parts, pts[k], pts[(k + 1) % pts.len()], m);
        }
        for (cap, w) in [(self.cap_low, self.w0), (self.cap_high, self.w1)] {
            if cap {
                let ring: Vec<[f32; 3]> = pts.iter().map(|&p| self.lift(p, w)).collect();
                parts.fan(&ring, m);
            }
        }
    }
    pub(super) fn rect(&self, (min, max): (P2, P2), w: f32) -> [[f32; 3]; 4] {
        [min, [max[0], min[1]], max, [min[0], max[1]]].map(|p| self.lift(p, w))
    }
}

/// The meshes of a proxy: one for everything static and one per dynamic footprint
/// (with its footprint index).
pub(super) struct ProxyGeometry {
    pub(super) statics: MeshParts,
    pub(super) dynamics: Vec<(usize, AcousticMesh)>,
}

fn extrusion(st: &Proxy2DSettings, top_open: bool) -> Extrusion {
    match st.plane {
        ProxyPlane::SideView => Extrusion {
            plane: st.plane,
            w0: -0.5 * st.depth_m,
            w1: 0.5 * st.depth_m,
            cap_low: !st.enclose_depth,
            cap_high: !st.enclose_depth,
        },
        ProxyPlane::TopDown => Extrusion {
            plane: st.plane,
            w0: 0.0,
            w1: st.wall_height_m,
            cap_low: !st.floor,
            cap_high: top_open,
        },
    }
}

/// Extrudes the footprints, then adds the enclosure walls and the planes spanning
/// `span` (front/back in side view, floor/ceiling top down).
pub(super) fn proxy_geometry(
    footprints: &[Footprint],
    outlines: &[Vec<P2>],
    st: &Proxy2DSettings,
    enclosure: Option<(P2, P2)>,
    span: Option<(P2, P2)>,
) -> ProxyGeometry {
    let top_open = !st.ceiling || st.open_sky;
    let ex = extrusion(st, top_open);
    let mut statics = MeshParts::new();
    let mut dynamics: Vec<(usize, AcousticMesh)> = Vec::new();
    for (i, (f, pts)) in footprints.iter().zip(outlines).enumerate() {
        match f.mobility {
            Mobility::Static => ex.prism(&mut statics, pts, f.material),
            Mobility::Dynamic => {
                let mut parts = MeshParts::new();
                ex.prism(&mut parts, pts, f.material);
                dynamics.push((i, parts.into_mesh()));
            }
        }
    }
    if let Some((min, max)) = enclosure {
        let corners = [min, [max[0], min[1]], max, [min[0], max[1]]];
        let side_view = st.plane == ProxyPlane::SideView;
        for (edge, m, present) in [
            (0usize, st.floor_material, !side_view || st.floor),
            (1, st.material, true),
            (2, st.ceiling_material, !side_view || !top_open),
            (3, st.material, true),
        ] {
            if present {
                let m = if side_view { m } else { st.material };
                ex.wall(&mut statics, corners[edge], corners[(edge + 1) % 4], m);
            }
        }
    }
    if let Some(rect) = span {
        match st.plane {
            ProxyPlane::SideView => {
                if st.enclose_depth {
                    statics.quad(ex.rect(rect, ex.w0), st.side_material);
                    statics.quad(ex.rect(rect, ex.w1), st.side_material);
                }
            }
            ProxyPlane::TopDown => {
                if st.floor {
                    statics.quad(ex.rect(rect, ex.w0), st.floor_material);
                }
                if !top_open {
                    statics.quad(ex.rect(rect, ex.w1), st.ceiling_material);
                }
            }
        }
    }
    ProxyGeometry { statics, dynamics }
}
