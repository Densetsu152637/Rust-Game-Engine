//! Headless Rapier worlds. Coordinates are meters, seconds and kilograms.
//!
//! The crate is ECS-free. [`dim2`] and [`dim3`] are thin dimension modules that compile the
//! same dimension-generic sources (`world.rs` and `features/**`) against `rapier2d` and
//! `rapier3d`. Feature modules extend `World` with `impl World` blocks and keep their own
//! per-world side tables through the crate-internal `Extension` seam described in
//! `src/world.rs` and `docs/physics.md#extension-seams`.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]
// Dimension-generic sources are deliberately compiled once per dimension module.
#![allow(clippy::duplicate_mod)]
pub mod dim2;
pub mod dim3;
mod layers;
/// Two-dimensional world; see [`dim2`] for its body, shape and pose types.
///
/// ```
/// use engine_physics::{BodyKind, Material, World2D, dim2};
/// let mut world = World2D::new([0.0, -9.81], 16)?;
/// let floor = dim2::BodyDesc { kind: BodyKind::Fixed, ..Default::default() };
/// world.insert(1, floor, dim2::Shape::Box { half_extents: [10.0, 0.5] }, Material::default())?;
/// let ball = dim2::BodyDesc { position: [0.0, 4.0], ..Default::default() };
/// world.insert(2, ball, dim2::Shape::Ball { radius: 0.5 }, Material::default())?;
/// for _ in 0..240 {
///     world.step(1.0 / 60.0)?;
/// }
/// let pose = world.pose(2).ok_or(engine_physics::Error::NotFound("ball"))?;
/// assert!(pose.position[1] < 4.0 && pose.position[1] > 0.0);
/// # Ok::<(), engine_physics::Error>(())
/// ```
pub use dim2::World as World2D;
/// Three-dimensional world; see [`dim3`] for its body, shape and pose types.
///
/// ```
/// use engine_physics::{Material, World3D, dim3};
/// let mut world = World3D::new([0.0, -9.81, 0.0], 1024)?;
/// world.insert(7, dim3::BodyDesc::default(), dim3::Shape::Ball { radius: 0.5 }, Material::default())?;
/// world.step(1.0 / 60.0)?;
/// let pose = world.pose(7).ok_or(engine_physics::Error::NotFound("body 7"))?;
/// assert!(pose.position[1] < 0.0, "gravity pulls the ball down");
/// # Ok::<(), engine_physics::Error>(())
/// ```
pub use dim3::World as World3D;
pub use layers::{CollisionLayers, MAX_LAYER_NAME, MAX_LAYERS};
// Joint value types shared by both dimensions (docs/physics-joints.md).
#[path = "features/joints/common.rs"]
mod joint_types;
pub use joint_types::{AxisMode, BreakLimits, JointBroken, JointOptions, MotorDesc};

/// Most points accepted by a convex hull shape.
pub const MAX_HULL_POINTS: usize = 4096;
/// Most vertices accepted by a triangle mesh shape.
pub const MAX_MESH_VERTICES: usize = 65_536;
/// Most triangles accepted by a triangle mesh shape.
pub const MAX_MESH_TRIANGLES: usize = 131_072;
/// Most height samples accepted by a heightfield (3D: rows x columns).
pub const MAX_HEIGHTFIELD_SAMPLES: usize = 1_048_576;
/// Most parts accepted by a compound shape.
pub const MAX_COMPOUND_PARTS: usize = 64;
/// Upper bound for `set_solver_iterations` in both dimensions.
pub const MAX_SOLVER_ITERATIONS: usize = 64;

/// Why a physics call was rejected.
///
/// Each variant carries a short static description; [`std::fmt::Display`] prints it
/// unchanged, so messages stay stable for logs and script error text. A rejected call
/// leaves the world unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// An argument, descriptor or setting is out of range, non-finite or inconsistent.
    #[error("{0}")]
    Invalid(&'static str),
    /// No body, joint, character, vehicle or collision layer has the given ID or name.
    #[error("{0}")]
    NotFound(&'static str),
    /// The ID or name is already in use, or the body already has that role.
    #[error("{0}")]
    AlreadyExists(&'static str),
    /// A body, joint or layer limit of the world is reached.
    #[error("{0}")]
    CapacityExceeded(&'static str),
    /// The operation needs a different [`BodyKind`] than the body has.
    #[error("{0}")]
    WrongBodyKind(&'static str),
    /// The query or joint form is not supported for these shapes or settings.
    #[error("{0}")]
    Unsupported(&'static str),
}
/// Result of fallible physics calls.
pub type Result<T> = std::result::Result<T, Error>;
/// How a body moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BodyKind {
    /// Never moves; infinite mass.
    Fixed,
    /// Moved by forces, impulses, gravity and contacts.
    Dynamic,
    /// Moved only by its pose target (position-based); pushes dynamic bodies.
    Kinematic,
}
/// How two touching colliders combine friction or restitution coefficients.
///
/// When the two colliders disagree, Rapier applies the higher-priority rule:
/// `Max > Multiply > Min > Average`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum CombineRule {
    /// Mean of the two coefficients.
    #[default]
    Average,
    /// Smaller coefficient.
    Min,
    /// Larger coefficient.
    Max,
    /// Product of the coefficients.
    Multiply,
}
/// Surface and mass properties of a body's collider.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// Density in kg per cubic meter (2D: per square meter); sets the body mass.
    pub density: f32,
    /// Friction coefficient.
    pub friction: f32,
    /// Restitution (bounciness) in `0..=1`.
    pub restitution: f32,
    /// How friction combines with the other collider's.
    pub friction_combine: CombineRule,
    /// How restitution combines with the other collider's.
    pub restitution_combine: CombineRule,
    /// A sensor reports overlaps as collision events but produces no contact forces.
    pub sensor: bool,
    /// Raw membership bits. [`CollisionLayers::apply`] fills this from a named layer.
    pub layer: u32,
    /// Raw filter bits; a pair interacts only when each side's layer meets the other's mask.
    pub mask: u32,
}
impl Default for Material {
    fn default() -> Self {
        Self {
            density: 1.0,
            friction: 0.5,
            restitution: 0.0,
            friction_combine: CombineRule::Average,
            restitution_combine: CombineRule::Average,
            sensor: false,
            layer: 1,
            mask: u32::MAX,
        }
    }
}
impl Material {
    /// Density in 1e-6..=1e4, friction in 0..=1e4 and restitution in 0..=1, all finite.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a value is non-finite or out of range.
    pub fn validate(self) -> Result<()> {
        if !self.density.is_finite()
            || !(0.000001..=10000.).contains(&self.density)
            || !self.friction.is_finite()
            || !(0.0..=10000.).contains(&self.friction)
            || !self.restitution.is_finite()
            || !(0.0..=1.0).contains(&self.restitution)
        {
            return Err(Error::Invalid("invalid physics material"));
        }
        Ok(())
    }
}
/// Two bodies started or stopped touching (or overlapping, for sensors).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollisionEvent {
    /// The body with the smaller ID.
    pub first: u64,
    /// The body with the larger ID.
    pub second: u64,
    /// `true` when contact started, `false` when it ended.
    pub started: bool,
}
/// Closest body hit by [`World2D::raycast`] or [`World3D::raycast`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RayHit {
    /// The body that was hit.
    pub id: u64,
    /// Distance from the ray origin in meters.
    pub distance: f32,
}
fn finite(values: &[f32]) -> bool {
    values.iter().all(|v| v.is_finite() && v.abs() <= 1e8)
}
fn dimension(value: f32) -> bool {
    value.is_finite() && (0.000001..=10000.).contains(&value)
}
fn valid_joint_limits(limits: Option<[f32; 2]>) -> bool {
    limits.is_none_or(|v| {
        finite(&v) && v[0] <= v[1] && v[0] >= -std::f32::consts::PI && v[1] <= std::f32::consts::PI
    })
}
fn valid_linear_limits(limits: [f32; 2]) -> bool {
    finite(&limits) && limits[0] <= limits[1]
}
fn valid_hull<const N: usize>(points: &[[f32; N]]) -> Result<()> {
    if points.len() <= N || points.len() > MAX_HULL_POINTS {
        return Err(Error::Invalid(
            "convex hull needs between dim+1 and 4096 points",
        ));
    }
    if !points.iter().all(|p| finite(p)) {
        return Err(Error::Invalid("invalid convex hull points"));
    }
    Ok(())
}
fn valid_mesh<const N: usize>(vertices: &[[f32; N]], indices: &[[u32; 3]]) -> Result<()> {
    if vertices.len() < 3
        || vertices.len() > MAX_MESH_VERTICES
        || indices.is_empty()
        || indices.len() > MAX_MESH_TRIANGLES
    {
        return Err(Error::Invalid(
            "triangle mesh vertex or triangle count out of range",
        ));
    }
    if !vertices.iter().all(|v| finite(v)) {
        return Err(Error::Invalid("invalid triangle mesh vertices"));
    }
    if indices
        .iter()
        .flatten()
        .any(|&i| i as usize >= vertices.len())
    {
        return Err(Error::Invalid("triangle mesh index out of range"));
    }
    Ok(())
}
fn valid_heights(heights: &[f32], scale: &[f32]) -> Result<()> {
    if !finite(heights) || !scale.iter().all(|&s| dimension(s)) {
        return Err(Error::Invalid("invalid heightfield heights or scale"));
    }
    Ok(())
}
