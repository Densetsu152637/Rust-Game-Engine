//! Two-dimensional world: XY meters and radians about Z.
use rapier::math::Pose;
use rapier::prelude::*;
use rapier2d as rapier;
/// A point or vector `[x, y]` in meters (or m/s, N s, depending on use).
pub type Position = [f32; 2];
/// Rotation angle about Z in radians.
pub type Orientation = f32;
/// Angular impulse about Z in N m s.
pub type AngularImpulse = f32;
/// Angular velocity about Z in rad/s.
pub type AngularVelocity = f32;
#[path = "world.rs"]
mod world;
pub use world::{BodyVelocity, World};
use world::{Core, Extension};
// Feature registrations: one `#[path] mod` item each (docs/physics.md#extension-seams).
#[path = "features/joints/dim2.rs"]
mod joints;
pub use joints::{Angles, Dof, Frame, JointDesc, JointState};
#[path = "features/character.rs"]
mod character;
pub use character::{
    Autostep, CharacterDesc, CharacterEvent, CharacterEventKind, CharacterState,
    MAX_CHARACTER_EVENTS,
};
#[path = "features/queries.rs"]
mod queries;
pub use queries::{
    KindFilter, MAX_QUERY_EXCLUDES, MAX_QUERY_HITS, OverlapHit, PointHit, QueryFilter, QueryHits,
    RayCastHit, SensorFilter, ShapeCastHit, ShapeSweep,
};
#[path = "features/destruction.rs"]
mod destruction;
pub use destruction::ContactImpulse;
#[path = "features/debug/dim2.rs"]
mod debug;
pub use debug::{
    DebugAnchor, DebugCollider, DebugContact, DebugContributor, DebugLine, DebugLines,
    DebugOptions, DebugPart, DebugShape, DebugSink, DebugState, DebugTotals, DebugView,
    MAX_DEBUG_ITEMS,
};
/// How a body starts: kind, pose, velocity and continuous collision detection.
#[derive(Clone, Copy, Debug)]
pub struct BodyDesc {
    /// Fixed, dynamic or kinematic.
    pub kind: crate::BodyKind,
    /// Initial position in meters.
    pub position: Position,
    /// Initial rotation in radians.
    pub rotation: f32,
    /// Initial linear velocity in m/s.
    pub velocity: Position,
    /// Initial angular velocity in rad/s.
    pub angular_velocity: f32,
    /// Continuous collision detection, so fast bodies do not tunnel through thin ones.
    pub ccd: bool,
}
impl Default for BodyDesc {
    fn default() -> Self {
        Self {
            kind: crate::BodyKind::Dynamic,
            position: [0.; 2],
            rotation: 0.,
            velocity: [0.; 2],
            angular_velocity: 0.,
            ccd: false,
        }
    }
}
impl BodyDesc {
    fn validate(self) -> crate::Result<()> {
        if !crate::finite(&self.position)
            || !crate::finite(&self.velocity)
            || !valid_rotation(self.rotation)
            || !crate::finite(&[self.angular_velocity])
        {
            return Err(crate::Error::Invalid("invalid body"));
        }
        Ok(())
    }
}
/// Pose and linear velocity of a body.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BodyPose {
    /// Position in meters.
    pub position: Position,
    /// Rotation in radians.
    pub rotation: f32,
    /// Linear velocity in m/s.
    pub velocity: Position,
}
/// Collider geometry in body-local coordinates.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Shape {
    /// Axis-aligned rectangle.
    Box {
        /// Half width and half height in meters.
        half_extents: Position,
    },
    /// Circle around the body origin.
    Ball {
        /// Radius in meters.
        radius: f32,
    },
    /// Y-axis capsule: half segment height plus radius.
    Capsule {
        /// Half the segment length in meters.
        half_height: f32,
        /// Radius in meters.
        radius: f32,
    },
    /// Convex polygon hull of 3..=4096 points; collinear or degenerate sets fail.
    ConvexHull {
        /// Hull points in body-local meters.
        points: Vec<Position>,
    },
    /// Fixed or kinematic bodies only. Each triangle indexes `vertices`.
    TriMesh {
        /// Vertices in body-local meters.
        vertices: Vec<Position>,
        /// Triangles as vertex index triples.
        indices: Vec<[u32; 3]>,
    },
    /// Fixed or kinematic bodies only. Samples are evenly spaced along X over `scale[0]`
    /// meters centred on the body origin; every height is multiplied by `scale[1]`.
    HeightField {
        /// Height samples, 2..=[`crate::MAX_HEIGHTFIELD_SAMPLES`].
        heights: Vec<f32>,
        /// Width in meters and height multiplier.
        scale: Position,
    },
    /// Rigid convex parts (no meshes, heightfields or nested compounds), 1..=64.
    Compound {
        /// The parts, each posed in body-local coordinates.
        parts: Vec<CompoundPart>,
    },
}
/// One part of [`Shape::Compound`], posed in body-local coordinates.
#[derive(Clone, Debug)]
pub struct CompoundPart {
    /// Part position in body-local meters.
    pub position: Position,
    /// Part rotation in radians.
    pub rotation: Orientation,
    /// Part geometry; a convex shape.
    pub shape: Shape,
}
impl Shape {
    fn static_only(&self) -> bool {
        matches!(self, Self::TriMesh { .. } | Self::HeightField { .. })
    }
    fn shared(&self) -> crate::Result<SharedShape> {
        use crate::{Error, dimension};
        match self {
            Self::Box { half_extents: h } if h.iter().copied().all(dimension) => {
                Ok(SharedShape::cuboid(h[0], h[1]))
            }
            Self::Ball { radius: r } if dimension(*r) => Ok(SharedShape::ball(*r)),
            Self::Capsule {
                half_height: h,
                radius: r,
            } if h.is_finite() && (0.0..=10000.).contains(h) && dimension(*r) => {
                Ok(SharedShape::capsule_y(*h, *r))
            }
            Self::ConvexHull { points } => {
                crate::valid_hull(points)?;
                let points: Vec<_> = points.iter().map(|p| vector(*p)).collect();
                SharedShape::convex_hull(&points)
                    // Parry accepts flat hulls; reject them so dynamic hulls always have mass.
                    .filter(|hull| hull.mass_properties(1.).mass() > 1e-9)
                    .ok_or(Error::Invalid("degenerate convex hull"))
            }
            Self::TriMesh { vertices, indices } => {
                crate::valid_mesh(vertices, indices)?;
                let vertices = vertices.iter().map(|v| vector(*v)).collect();
                SharedShape::trimesh(vertices, indices.clone())
                    .map_err(|_| Error::Invalid("invalid triangle mesh"))
            }
            Self::HeightField { heights, scale } => {
                if heights.len() < 2 || heights.len() > crate::MAX_HEIGHTFIELD_SAMPLES {
                    return Err(Error::Invalid("heightfield needs 2..=1048576 samples"));
                }
                crate::valid_heights(heights, scale)?;
                Ok(SharedShape::heightfield(heights.clone(), vector(*scale)))
            }
            Self::Compound { parts } => {
                if parts.is_empty() || parts.len() > crate::MAX_COMPOUND_PARTS {
                    return Err(Error::Invalid("compound needs 1..=64 parts"));
                }
                let mut shapes = Vec::with_capacity(parts.len());
                for part in parts {
                    if part.shape.static_only() || matches!(part.shape, Self::Compound { .. }) {
                        return Err(Error::Invalid("compound parts must be convex shapes"));
                    }
                    if !crate::finite(&part.position) || !valid_rotation(part.rotation) {
                        return Err(Error::Invalid("invalid compound part pose"));
                    }
                    let pose = Pose::from_parts(vector(part.position), rotation(part.rotation));
                    shapes.push((pose, part.shape.shared()?));
                }
                Ok(SharedShape::compound(shapes))
            }
            _ => Err(Error::Invalid("invalid collider dimensions")),
        }
    }
}
fn vector(v: Position) -> Vector {
    Vector::new(v[0], v[1])
}
fn rotation(v: f32) -> Rotation {
    Rotation::new(v)
}
fn angular(v: f32) -> f32 {
    v
}
fn valid_angular(v: AngularImpulse) -> bool {
    crate::finite(&[v])
}
fn valid_rotation(v: f32) -> bool {
    crate::finite(&[v])
}
fn body_pose(b: &RigidBody) -> BodyPose {
    BodyPose {
        position: b.translation().to_array(),
        rotation: b.rotation().angle(),
        velocity: b.linvel().to_array(),
    }
}
fn angular_velocity(b: &RigidBody) -> AngularVelocity {
    b.angvel()
}
