//! Symmetric 4x4 quadric error matrices (Garland-Heckbert).

use glam::{DMat3, DVec3};

/// Upper triangle of a symmetric 4x4 plane quadric, row-major.
#[derive(Clone, Copy, Default)]
pub(super) struct Quadric([f64; 10]);

impl Quadric {
    pub(super) fn from_plane(n: DVec3, d: f64, w: f64) -> Self {
        Self([
            w * n.x * n.x,
            w * n.x * n.y,
            w * n.x * n.z,
            w * n.x * d,
            w * n.y * n.y,
            w * n.y * n.z,
            w * n.y * d,
            w * n.z * n.z,
            w * n.z * d,
            w * d * d,
        ])
    }

    pub(super) fn add(&mut self, o: &Quadric) {
        for (a, b) in self.0.iter_mut().zip(o.0) {
            *a += b;
        }
    }

    pub(super) fn sum(a: &Quadric, b: &Quadric) -> Quadric {
        let mut r = *a;
        r.add(b);
        r
    }

    pub(super) fn eval(&self, p: DVec3) -> f64 {
        let q = &self.0;
        (q[0] * p.x * p.x
            + 2.0 * q[1] * p.x * p.y
            + 2.0 * q[2] * p.x * p.z
            + 2.0 * q[3] * p.x
            + q[4] * p.y * p.y
            + 2.0 * q[5] * p.y * p.z
            + 2.0 * q[6] * p.y
            + q[7] * p.z * p.z
            + 2.0 * q[8] * p.z
            + q[9])
            .max(0.0)
    }

    pub(super) fn optimal(&self) -> Option<DVec3> {
        let q = &self.0;
        let m = DMat3::from_cols(
            DVec3::new(q[0], q[1], q[2]),
            DVec3::new(q[1], q[4], q[5]),
            DVec3::new(q[2], q[5], q[7]),
        );
        let trace = q[0] + q[4] + q[7];
        let det = m.determinant();
        if !det.is_finite() || det.abs() <= 1e-10 * trace * trace * trace {
            return None;
        }
        let x = -(m.inverse() * DVec3::new(q[3], q[6], q[8]));
        x.is_finite().then_some(x)
    }
}
