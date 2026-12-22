//! 2D to 3D proxy synthesizer (section 5.2 b).
//!
//! Footprints are convex polygons in game (world) units. With `s = 1 /
//! units_per_meter` the game point `(x, y)` maps to acoustic metres as:
//!
//! - `SideView`: `(x s, y s, z)`; footprints are prisms over `z` in
//!   `[-depth/2, +depth/2]`; sources and the listener sit at `z = 0`.
//! - `TopDown`: `(x s, h, -y s)`; footprints are prisms over `h` in
//!   `[0, wall_height]`; sources and the listener sit at `h = ear_height`, and game
//!   `+y` (screen up) is acoustic forward `-Z`.
//!
//! Circles become 12-gons and capsules two 6-segment semicircles joined into one
//! convex 14-gon (half height along local `y`). Polygons must be convex (either
//! winding) with at most `WorldLimits::max_footprint_vertices` points.
//!
//! The enclosure rectangle (`Auto`: footprint bounds plus `margin_m`; `Bounds`:
//! explicit, in game units) receives bounding faces:
//!
//! - Side view: bottom edge `floor_material` (if `floor`), top edge
//!   `ceiling_material` (if `ceiling && !open_sky`), left and right edges
//!   `material`, and front and back planes at `z = +-depth/2` with `side_material`
//!   (if `enclose_depth`).
//! - Top down: four walls `material` over `[0, wall_height]`, a floor at 0
//!   (`floor_material`, if `floor`) and a ceiling at `wall_height`
//!   (`ceiling_material`, if `ceiling && !open_sky`).
//!
//! With `Enclosure::None` there are no enclosure walls; the front/back planes (side
//! view) or floor/ceiling (top down) then span the footprint bounds, and no air
//! volume is reported. Footprint prisms omit end caps that coincide with those
//! planes. Static footprints share one static instance; each dynamic footprint gets
//! its own dynamic instance (see [`ProxyMapping::footprint_instance`] and
//! [`ProxyMapping::rigid_motion`]).

mod area;
mod build;
mod mesh;
mod outline;

use crate::{AcousticsError, Affine3, InstanceId, ListenerPose, ProxyPlane, math};

/// Polygon sides used for a circle.
pub const CIRCLE_SEGMENTS: usize = 12;
/// Segments per capsule semicircle.
pub const CAPSULE_ARC_SEGMENTS: usize = 6;

/// Air enclosed by the proxy (the whole level, all air cells together).
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct ProxyAir {
    /// Air volume, in m^3.
    pub volume_m3: f32,
    /// Reflecting boundary area (walls, floor, ceiling, front/back planes).
    pub surface_m2: f32,
    /// Boundary area left open (removed ceiling or floor, missing front/back).
    pub open_m2: f32,
}

/// Mapping from game space to proxy acoustic space, from
/// [`AcousticWorldBuilder::add_proxy_2d`](crate::AcousticWorldBuilder::add_proxy_2d).
#[derive(Clone, Debug, PartialEq)]
pub struct ProxyMapping {
    plane: ProxyPlane,
    scale: f32,
    ear_height_m: f32,
    air: Option<ProxyAir>,
    footprint_instances: Vec<InstanceId>,
    enclosure: Option<[[f32; 2]; 2]>,
}
impl ProxyMapping {
    /// Game position to acoustic position (side view `z = 0`, top down
    /// `h = ear_height`); the game `z` is ignored.
    pub fn to_acoustic(&self, world: [f32; 3]) -> [f32; 3] {
        let (x, y) = (world[0] * self.scale, world[1] * self.scale);
        match self.plane {
            ProxyPlane::SideView => [x, y, 0.0],
            ProxyPlane::TopDown => [x, self.ear_height_m, -y],
        }
    }
    /// Game listener pose to acoustic space. Side view keeps the game axes (the
    /// default listener faces `-Z` into the screen with `+Y` up). Top down faces the
    /// screen direction of the game `up` vector (`+y` maps to `-Z`) with acoustic
    /// `+Y` (the sky) up.
    pub fn pose_to_acoustic(&self, pose: ListenerPose) -> ListenerPose {
        let position = self.to_acoustic(pose.position);
        match self.plane {
            ProxyPlane::SideView => ListenerPose {
                position,
                forward: pose.forward,
                up: pose.up,
            },
            ProxyPlane::TopDown => ListenerPose {
                position,
                forward: math::normalize([pose.up[0], 0.0, -pose.up[1]])
                    .unwrap_or([0.0, 0.0, -1.0]),
                up: [0.0, 1.0, 0.0],
            },
        }
    }
    /// Acoustic metres per game unit (`1 / units_per_meter`).
    pub fn metres_per_unit(&self) -> f32 {
        self.scale
    }
    /// The plane the proxy was built with.
    pub fn plane(&self) -> ProxyPlane {
        self.plane
    }
    /// Enclosed air, when there is an enclosure.
    pub fn air(&self) -> Option<ProxyAir> {
        self.air
    }
    /// Enclosure rectangle in acoustic metres (`[min, max]` of `(x s, y s)`).
    pub fn enclosure_m(&self) -> Option<[[f32; 2]; 2]> {
        self.enclosure
    }
    /// Instance holding footprint `index` (static footprints share one static
    /// instance; dynamic footprints have their own).
    pub fn footprint_instance(&self, index: usize) -> Option<InstanceId> {
        self.footprint_instances.get(index).copied()
    }
    /// The instance that holds each footprint, in input order.
    pub fn footprint_instances(&self) -> &[InstanceId] {
        &self.footprint_instances
    }
    /// Acoustic transform of a dynamic footprint that moved rigidly since the build:
    /// rotated by `rotation` radians (counter-clockwise in game space) about the game
    /// point `pivot`, then translated by `translation` game units. Pass it to
    /// `AcousticWorld::set_instance_transform` for [`Self::footprint_instance`].
    pub fn rigid_motion(&self, translation: [f32; 2], rotation: f32, pivot: [f32; 2]) -> Affine3 {
        let (sn, c) = rotation.sin_cos();
        let s = self.scale;
        match self.plane {
            ProxyPlane::SideView => {
                let (px, py) = (pivot[0] * s, pivot[1] * s);
                [
                    c,
                    -sn,
                    0.0,
                    px + translation[0] * s - (c * px - sn * py),
                    sn,
                    c,
                    0.0,
                    py + translation[1] * s - (sn * px + c * py),
                    0.0,
                    0.0,
                    1.0,
                    0.0,
                ]
            }
            ProxyPlane::TopDown => {
                // Acoustic X = x s and Z = -y s, so a game rotation by `rotation`
                // is a rotation about +Y by the same angle.
                let (px, pz) = (pivot[0] * s, -pivot[1] * s);
                let (tx, tz) = (translation[0] * s, -translation[1] * s);
                [
                    c,
                    0.0,
                    sn,
                    px + tx - (c * px + sn * pz),
                    0.0,
                    1.0,
                    0.0,
                    0.0,
                    -sn,
                    0.0,
                    c,
                    pz + tz - (-sn * px + c * pz),
                ]
            }
        }
    }
}

type P2 = [f64; 2];

fn proxy_err(message: impl Into<String>) -> AcousticsError {
    AcousticsError::new("acoustics.proxy.invalid", message)
}
fn cross2(a: P2, b: P2) -> f64 {
    a[0] * b[1] - a[1] * b[0]
}
fn sub2(a: P2, b: P2) -> P2 {
    [a[0] - b[0], a[1] - b[1]]
}
fn signed_area(p: &[P2]) -> f64 {
    (0..p.len())
        .map(|i| cross2(p[i], p[(i + 1) % p.len()]))
        .sum::<f64>()
        * 0.5
}
