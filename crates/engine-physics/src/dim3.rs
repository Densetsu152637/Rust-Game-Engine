//! Three-dimensional world: XYZ meters and normalized XYZW quaternions.
use rapier::math::Pose;
use rapier::parry::shape::{HeightField, HeightFieldCellStatus, HeightFieldFlags};
use rapier::parry::utils::Array2;
use rapier::prelude::*;
use rapier3d as rapier;
/// A point or vector `[x, y, z]` in meters (or m/s, N s, depending on use).
pub type Position = [f32; 3];
/// Quaternion in x,y,z,w order.
pub type Orientation = [f32; 4];
/// Angular impulse vector in N m s.
pub type AngularImpulse = [f32; 3];
/// Angular velocity vector in rad/s.
pub type AngularVelocity = [f32; 3];
#[path = "world.rs"]
mod world;
pub use world::{BodyVelocity, World};
use world::{Core, Extension};
// Feature registrations: one `#[path] mod` item each (docs/physics.md#extension-seams).
#[path = "features/joints/dim3.rs"]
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
#[path = "features/vehicle/dim3.rs"]
mod vehicle;
pub use vehicle::{
    AntiRollBar, DifferentialDesc, EngineDesc, GearboxDesc, GearboxMode, MAX_ANTI_ROLL_BARS,
    MAX_GEARS, MAX_TORQUE_SAMPLES, MAX_VEHICLE_EVENTS, MAX_WHEELS, PacejkaAxis, RAD_S_TO_RPM,
    SteeringDesc, SuspensionCast, TyreDesc, TyreForces, VehicleControls, VehicleDesc, VehicleEvent,
    VehicleEventKind, VehicleState, WheelDesc, WheelState, split_torque,
};
#[path = "features/debug/dim3.rs"]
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
    /// Initial orientation quaternion `[x, y, z, w]`.
    pub rotation: Orientation,
    /// Initial linear velocity in m/s.
    pub velocity: Position,
    /// Initial angular velocity in rad/s.
    pub angular_velocity: Position,
    /// Continuous collision detection, so fast bodies do not tunnel through thin ones.
    pub ccd: bool,
}
impl Default for BodyDesc {
    fn default() -> Self {
        Self {
            kind: crate::BodyKind::Dynamic,
            position: [0.; 3],
            rotation: [0., 0., 0., 1.],
            velocity: [0.; 3],
            angular_velocity: [0.; 3],
            ccd: false,
        }
    }
}
impl BodyDesc {
    fn validate(self) -> crate::Result<()> {
        if !crate::finite(&self.position)
            || !crate::finite(&self.velocity)
            || !valid_rotation(self.rotation)
            || !crate::finite(&self.angular_velocity)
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
    /// Orientation quaternion `[x, y, z, w]`.
    pub rotation: Orientation,
    /// Linear velocity in m/s.
    pub velocity: Position,
}
/// Collider geometry in body-local coordinates.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub enum Shape {
    /// Axis-aligned box.
    Box {
        /// Half extents along X, Y and Z in meters.
        half_extents: Position,
    },
    /// Sphere around the body origin.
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
    /// Y-axis cylinder: half height plus radius.
    Cylinder {
        /// Half the height in meters.
        half_height: f32,
        /// Radius in meters.
        radius: f32,
    },
    /// Convex hull of 4..=4096 points; coplanar or otherwise degenerate sets fail.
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
    /// Fixed or kinematic bodies only. `heights` is row-major: `rows` samples along Z, each
    /// with `columns` samples along X. The grid spans `scale[0]` x `scale[2]` meters centred on
    /// the body origin and every height is multiplied by `scale[1]`. `holes` is empty or one
    /// flag per cell, row-major over `(rows - 1) x (columns - 1)` cells; a flagged cell has
    /// both triangles removed, so nothing collides through it.
    HeightField {
        /// Samples along Z (at least 2).
        rows: usize,
        /// Samples along X (at least 2).
        columns: usize,
        /// `rows * columns` height samples, row-major.
        heights: Vec<f32>,
        /// Extent along X in meters, height multiplier, extent along Z in meters.
        scale: Position,
        /// Empty, or one hole flag per cell.
        holes: Vec<bool>,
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
    /// Part orientation quaternion `[x, y, z, w]`.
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
                Ok(SharedShape::cuboid(h[0], h[1], h[2]))
            }
            Self::Ball { radius: r } if dimension(*r) => Ok(SharedShape::ball(*r)),
            Self::Capsule {
                half_height: h,
                radius: r,
            } if h.is_finite() && (0.0..=10000.).contains(h) && dimension(*r) => {
                Ok(SharedShape::capsule_y(*h, *r))
            }
            Self::Cylinder {
                half_height: h,
                radius: r,
            } if dimension(*h) && dimension(*r) => Ok(SharedShape::cylinder(*h, *r)),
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
            Self::HeightField {
                rows,
                columns,
                heights,
                scale,
                holes,
            } => {
                if *rows < 2
                    || *columns < 2
                    || rows.checked_mul(*columns) != Some(heights.len())
                    || heights.len() > crate::MAX_HEIGHTFIELD_SAMPLES
                {
                    return Err(Error::Invalid(
                        "heightfield needs at least 2x2 samples matching rows x columns",
                    ));
                }
                crate::valid_heights(heights, scale)?;
                // Parry stores heights column-major with rows along Z.
                let mut data = vec![0.; heights.len()];
                for (index, height) in heights.iter().enumerate() {
                    data[index / columns + index % columns * rows] = *height;
                }
                let cells = (rows - 1) * (columns - 1);
                if !holes.is_empty() && holes.len() != cells {
                    return Err(Error::Invalid(
                        "heightfield holes need one flag per cell or none",
                    ));
                }
                let mut field = HeightField::with_flags(
                    Array2::new(*rows, *columns, data),
                    vector(*scale),
                    HeightFieldFlags::FIX_INTERNAL_EDGES,
                );
                let removed = HeightFieldCellStatus::LEFT_TRIANGLE_REMOVED
                    | HeightFieldCellStatus::RIGHT_TRIANGLE_REMOVED;
                for (cell, _) in holes.iter().enumerate().filter(|(_, hole)| **hole) {
                    // Cell (i, j): row i along Z, column j along X.
                    field.set_cell_status(cell / (columns - 1), cell % (columns - 1), removed);
                }
                Ok(SharedShape::new(field))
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
    Vector::new(v[0], v[1], v[2])
}
fn rotation(v: Orientation) -> Rotation {
    Rotation::from_xyzw(v[0], v[1], v[2], v[3]).normalize()
}
fn angular(v: Position) -> Vector {
    vector(v)
}
fn valid_angular(v: AngularImpulse) -> bool {
    crate::finite(&v)
}
fn valid_rotation(v: Orientation) -> bool {
    crate::finite(&v) && (v.iter().map(|n| n * n).sum::<f32>() - 1.).abs() < 0.01
}
fn body_pose(b: &RigidBody) -> BodyPose {
    BodyPose {
        position: b.translation().to_array(),
        rotation: b.rotation().to_array(),
        velocity: b.linvel().to_array(),
    }
}
fn angular_velocity(b: &RigidBody) -> AngularVelocity {
    b.angvel().to_array()
}
