use crate::{MaterialId, MeshId, Mobility};

/// A convex 2D shape in game units.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Footprint2D {
    /// A rotated rectangle.
    Rect {
        /// Centre.
        center: [f32; 2],
        /// Half width and half height before rotation.
        half_extents: [f32; 2],
        /// Counter-clockwise rotation, in radians.
        rotation: f32,
    },
    /// A circle, approximated by a polygon.
    Circle {
        /// Centre.
        center: [f32; 2],
        /// Radius.
        radius: f32,
    },
    /// A capsule along local `y`.
    Capsule {
        /// Centre.
        center: [f32; 2],
        /// Half the distance between the arc centres.
        half_height: f32,
        /// Radius of the end arcs.
        radius: f32,
        /// Counter-clockwise rotation, in radians.
        rotation: f32,
    },
    /// A convex polygon of either winding.
    Polygon {
        /// Vertices in order.
        points: Vec<[f32; 2]>,
    },
}
/// One footprint of the 2D proxy.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Footprint {
    /// Outline.
    pub shape: Footprint2D,
    /// Material of its surfaces.
    pub material: MaterialId,
    /// Static or dynamic.
    pub mobility: Mobility,
}
/// How the game plane maps into acoustic space (see the proxy rules in the crate README).
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyPlane {
    /// The game plane is the vertical `xy` plane.
    SideView,
    /// The game plane is the ground; game `+y` is acoustic forward.
    TopDown,
}
/// The outer rectangle around the footprints.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Enclosure {
    /// No enclosure walls.
    None,
    /// The footprint bounds plus a margin.
    Auto {
        /// Margin around the bounds, in metres.
        margin_m: f32,
    },
    /// An explicit rectangle in game units.
    Bounds {
        /// Lower corner.
        min: [f32; 2],
        /// Upper corner.
        max: [f32; 2],
    },
}
/// How footprints become a 3D proxy world.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Proxy2DSettings {
    /// Side view or top down.
    pub plane: ProxyPlane,
    /// Game units per acoustic metre.
    pub units_per_meter: f32,
    /// Side view: extrusion depth, in metres.
    pub depth_m: f32,
    /// Side view: close the front and back planes.
    pub enclose_depth: bool,
    /// Top down: wall height, in metres.
    pub wall_height_m: f32,
    /// Top down: height of sources and listener, in metres.
    pub ear_height_m: f32,
    /// Whether the floor is present.
    pub floor: bool,
    /// Whether the ceiling is present.
    pub ceiling: bool,
    /// Leave the ceiling out even when `ceiling` is set.
    pub open_sky: bool,
    /// Outer rectangle.
    pub enclosure: Enclosure,
    /// Material of the enclosure walls.
    pub material: MaterialId,
    /// Material of the floor.
    pub floor_material: MaterialId,
    /// Material of the ceiling.
    pub ceiling_material: MaterialId,
    /// Material of the front and back planes.
    pub side_material: MaterialId,
}

/// Listener pose in acoustic space.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ListenerPose {
    /// Position.
    pub position: [f32; 3],
    /// Facing direction.
    pub forward: [f32; 3],
    /// Up direction.
    pub up: [f32; 3],
}

/// Shape of an acoustic volume.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeShape {
    /// A box centred on the instance origin.
    Box {
        /// Half size along each axis.
        half_extents: [f32; 3],
    },
    /// A mesh added to the builder.
    Mesh(MeshId),
}
/// Whether a volume is an obstacle or a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VolumeKind {
    /// A closed obstacle.
    Solid,
    /// `open_faces` has one bit per face: -X, +X, -Y, +Y, -Z, +Z.
    Room {
        /// Open faces, one bit per entry of [`crate::BOX_FACES`].
        open_faces: u8,
    },
}
/// An explicit acoustic volume.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct AcousticVolume {
    /// Geometry.
    pub shape: VolumeShape,
    /// Solid or room.
    pub kind: VolumeKind,
    /// Material of its surfaces.
    pub material: MaterialId,
    /// Static or dynamic.
    pub mobility: Mobility,
}
