//! PBF solver kernels of one substep: neighbour lists, density constraint, collisions,
//! restitution, vorticity confinement and XSPH viscosity.

use super::Scratch;
use crate::MAX_NEIGHBORS;
use crate::grid::NeighborGrid;
use crate::kernel::Derived;
use crate::params::Domain;
use crate::proxy::{PreparedProxy, ProxyPose};
use glam::Vec3;

/// Build CSR neighbour lists on `positions`; returns the number of dropped entries.
pub(super) fn build_neighbors(
    grid: &mut NeighborGrid,
    positions: &[Vec3],
    h: f32,
    start: &mut Vec<u32>,
    list: &mut Vec<u32>,
) -> usize {
    grid.build(positions, h);
    let h2 = h * h;
    start.clear();
    list.clear();
    start.push(0);
    let mut overflow = 0;
    for (i, &xi) in positions.iter().enumerate() {
        let begin = list.len();
        grid.for_each_candidate(xi, |j| {
            if j as usize != i && positions[j as usize].distance_squared(xi) < h2 {
                list.push(j);
            }
        });
        let count = list.len() - begin;
        if count > MAX_NEIGHBORS {
            overflow += count - MAX_NEIGHBORS;
            list.truncate(begin + MAX_NEIGHBORS);
        }
        start.push(list.len() as u32);
    }
    overflow
}

fn neighbors_of(s: &Scratch, i: usize) -> &[u32] {
    &s.neighbors[s.neighbor_start[i] as usize..s.neighbor_start[i + 1] as usize]
}

/// Wall boundary density at `x` and its gradient with respect to `x`.
#[inline]
pub(super) fn wall_terms(d: &Derived, domain: &Domain, x: Vec3) -> (f32, Vec3) {
    let mut rho = 0.0;
    let mut grad = Vec3::ZERO;
    for axis in 0..3 {
        let (w, dw) = d.wall(x[axis] - domain.min[axis]);
        rho += w;
        grad[axis] += dw;
        let (w, dw) = d.wall(domain.max[axis] - x[axis]);
        rho += w;
        grad[axis] -= dw;
    }
    (rho, grad)
}

/// Densities and lambdas for the unilateral density constraint `max(rho / rho0 - 1, 0)`.
pub(super) fn solve_lambda(d: &Derived, domain: &Domain, s: &mut Scratch, density: &mut [f32]) {
    let k = &d.kernel;
    for (i, density) in density.iter_mut().enumerate() {
        let xi = s.predicted[i];
        let mut rho = d.self_density;
        let mut grad_i = Vec3::ZERO;
        let mut grad_sq = 0.0;
        for &j in neighbors_of(s, i) {
            let r = xi - s.predicted[j as usize];
            let r2 = r.length_squared();
            if r2 >= k.h2 {
                continue;
            }
            rho += d.mass * k.w(r2);
            let g = k.grad(r, r2.sqrt()) * d.volume;
            grad_i += g;
            grad_sq += g.length_squared();
        }
        let (wall_rho, wall_grad) = wall_terms(d, domain, xi);
        rho += wall_rho;
        grad_i += wall_grad * d.inv_rest;
        *density = rho;
        let c = (rho * d.inv_rest - 1.0).max(0.0);
        s.lambda[i] = -c / (grad_i.length_squared() + grad_sq + d.epsilon);
    }
}

/// Position corrections from lambdas, tensile correction and wall boundary terms.
pub(super) fn solve_delta(d: &Derived, domain: &Domain, s: &mut Scratch) {
    let k = &d.kernel;
    for i in 0..s.predicted.len() {
        let xi = s.predicted[i];
        let li = s.lambda[i];
        let mut dp = Vec3::ZERO;
        for &j in neighbors_of(s, i) {
            let j = j as usize;
            let r = xi - s.predicted[j];
            let r2 = r.length_squared();
            if r2 >= k.h2 {
                continue;
            }
            let mut pair = li + s.lambda[j];
            if d.tensile_scale > 0.0 {
                let ratio = k.w(r2) * d.inv_w_dq;
                let ratio2 = ratio * ratio;
                pair -= d.tensile_scale * ratio2 * ratio2;
            }
            dp += k.grad(r, r2.sqrt()) * pair;
        }
        dp *= d.volume;
        if li != 0.0 {
            let (_, wall_grad) = wall_terms(d, domain, xi);
            dp += wall_grad * (li * d.inv_rest);
        }
        s.delta[i] = dp;
    }
}

/// Proxy and domain collision for one particle position.
pub(super) struct Collide<'a> {
    pub(super) derived: &'a Derived,
    pub(super) domain: &'a Domain,
    pub(super) proxies: &'a [PreparedProxy],
    pub(super) poses: &'a [ProxyPose],
    pub(super) h: f32,
}

impl Collide<'_> {
    /// Push `x` out of proxies and into the domain with Coulomb position friction relative to
    /// the substep start `x0`. Proxy corrections are accumulated as impulses on the proxies.
    #[inline]
    pub(super) fn resolve(
        &self,
        x0: Vec3,
        mut x: Vec3,
        walls: &mut u8,
        impulses: &mut [(Vec3, Vec3)],
    ) -> Vec3 {
        let radius = self.derived.radius;
        let impulse_scale = self.derived.mass / self.h;
        for (k, proxy) in self.proxies.iter().enumerate() {
            let pose = &self.poses[k];
            let Some(contact) = proxy.contact(pose, x, radius) else {
                continue;
            };
            let before = x;
            let depth = radius - contact.distance;
            x += contact.normal * depth;
            if proxy.friction > 0.0 {
                let surface = proxy.surface_velocity(pose, x) * self.h;
                let relative = (x - x0) - surface;
                let tangential = relative - contact.normal * relative.dot(contact.normal);
                x -= friction_correction(tangential, proxy.friction * depth);
            }
            let impulse = (before - x) * impulse_scale;
            impulses[k].0 += impulse;
            if !proxy.is_plane() {
                let point = x - contact.normal * radius;
                impulses[k].1 += (point - pose.position).cross(impulse);
            }
        }
        let lower = self.domain.min + Vec3::splat(radius);
        let upper = self.domain.max - Vec3::splat(radius);
        let friction = self.domain.friction;
        for axis in 0..3 {
            let depth = if x[axis] < lower[axis] {
                *walls |= 1 << (2 * axis);
                lower[axis] - x[axis]
            } else if x[axis] > upper[axis] {
                *walls |= 1 << (2 * axis + 1);
                x[axis] - upper[axis]
            } else {
                continue;
            };
            x[axis] = x[axis].clamp(lower[axis], upper[axis]);
            if friction > 0.0 {
                let mut tangential = x - x0;
                tangential[axis] = 0.0;
                x -= friction_correction(tangential, friction * depth);
            }
        }
        x
    }
}

/// Coulomb position friction: cancel the tangential displacement up to `limit`.
#[inline]
fn friction_correction(tangential: Vec3, limit: f32) -> Vec3 {
    let length = tangential.length();
    if length <= 1.0e-12 {
        return Vec3::ZERO;
    }
    tangential * (limit / length).min(1.0)
}

/// Restitution against touched domain walls (bit `2a` = min wall, `2a + 1` = max wall).
pub(super) fn restitute(mut v: Vec3, incoming: Vec3, walls: u8, restitution: f32) -> Vec3 {
    for axis in 0..3 {
        if walls & (1 << (2 * axis)) != 0 {
            let target = restitution * (-incoming[axis]).max(0.0);
            v[axis] = v[axis].max(target);
        }
        if walls & (1 << (2 * axis + 1)) != 0 {
            let target = restitution * incoming[axis].max(0.0);
            v[axis] = v[axis].min(-target);
        }
    }
    v
}

/// Vorticity confinement (Fedkiw et al. 2001 as used by PBF): `v += strength_dt * N x w`.
pub(super) fn confine_vorticity(
    d: &Derived,
    strength_dt: f32,
    s: &mut Scratch,
    velocity: &mut [Vec3],
) {
    let k = &d.kernel;
    let n = velocity.len();
    s.vorticity.resize(n, Vec3::ZERO);
    for i in 0..n {
        let xi = s.predicted[i];
        let mut w = Vec3::ZERO;
        for &j in neighbors_of(s, i) {
            let j = j as usize;
            let r = xi - s.predicted[j];
            let len = r.length();
            w += k.grad(r, len).cross(velocity[j] - velocity[i]);
        }
        s.vorticity[i] = w * d.volume;
    }
    for i in 0..n {
        let xi = s.predicted[i];
        let wi = s.vorticity[i].length();
        let mut eta = Vec3::ZERO;
        for &j in neighbors_of(s, i) {
            let j = j as usize;
            let r = xi - s.predicted[j];
            eta += k.grad(r, r.length()) * (s.vorticity[j].length() - wi);
        }
        let length = eta.length();
        s.delta[i] = if length > 1.0e-9 {
            (eta / length).cross(s.vorticity[i]) * strength_dt
        } else {
            Vec3::ZERO
        };
    }
    for (v, dv) in velocity.iter_mut().zip(&s.delta) {
        *v += *dv;
    }
}

/// Symmetric (momentum-conserving) XSPH viscosity: `v_i += c * sum V W_ij (v_j - v_i)`.
pub(super) fn apply_xsph(d: &Derived, c: f32, s: &mut Scratch, velocity: &mut [Vec3]) {
    let k = &d.kernel;
    for i in 0..velocity.len() {
        let xi = s.predicted[i];
        let mut dv = Vec3::ZERO;
        for &j in neighbors_of(s, i) {
            let j = j as usize;
            let w = k.w(xi.distance_squared(s.predicted[j]));
            dv += (velocity[j] - velocity[i]) * w;
        }
        s.delta[i] = dv * (c * d.volume);
    }
    for (v, dv) in velocity.iter_mut().zip(&s.delta) {
        *v += *dv;
    }
}
