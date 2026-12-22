//! Authored simulation components and the simulation configuration.
use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// `engine.AnimationPlayer`: plays one animation clip.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnimationPlayer {
    /// Name of the clip.
    pub clip: String,
    /// Whether the clip repeats.
    pub looping: bool,
    /// Playback speed multiplier.
    pub speed: f32,
    /// Authored ids of the entities the clip animates.
    pub bindings: Vec<String>,
}
/// Mesh-local deformation binding. Node indices refer to the retained model document.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkinBinding {
    /// The model asset.
    pub model: String,
    /// Index of the mesh node.
    pub mesh_node: usize,
    /// Index of the primitive within the mesh.
    pub primitive: usize,
    /// Authored ids of the bound node entities.
    pub bindings: Vec<String>,
}
impl Default for AnimationPlayer {
    fn default() -> Self {
        Self {
            clip: String::new(),
            looping: true,
            speed: 1.,
            bindings: vec![],
        }
    }
}
/// `engine.NavigationAgent`: follows waypoints or a navmesh route.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationAgent {
    /// Points to visit.
    pub waypoints: Vec<[f32; 3]>,
    /// Movement speed.
    pub speed: f32,
    /// The navmesh to route on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navmesh: Option<String>,
    /// Destination to route to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<[f32; 3]>,
    /// Path query settings.
    pub query: engine_navigation::QuerySettings,
    /// Increment from a native callback to request a new route from the current pose.
    pub repath: u64,
}
impl Default for NavigationAgent {
    fn default() -> Self {
        Self {
            waypoints: vec![],
            speed: 1.,
            navmesh: None,
            target: None,
            query: Default::default(),
            repath: 0,
        }
    }
}

/// Settings of the simulation.
#[derive(Clone, Debug)]
pub struct SimulationConfig {
    /// Gravity of the 2D world.
    pub gravity_2d: [f32; 2],
    /// Gravity of the 3D world.
    pub gravity_3d: [f32; 3],
    /// Largest number of bodies.
    pub body_capacity: usize,
}
impl Default for SimulationConfig {
    fn default() -> Self {
        Self {
            gravity_2d: [0., -9.81],
            gravity_3d: [0., -9.81, 0.],
            body_capacity: 16384,
        }
    }
}

/// Crowd-steered agent: ORCA avoidance over a baked NavMesh. Agents sharing a `navmesh` avoid
/// each other. Mutually exclusive with `engine.NavigationAgent`.
///
///
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CrowdAgent {
    /// The navmesh to route on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navmesh: Option<String>,
    /// Destination to route to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<[f32; 3]>,
    /// Avoidance radius.
    pub radius: f32,
    /// Largest speed.
    pub max_speed: f32,
    /// Distance at which the target counts as reached.
    pub arrival_radius: f32,
    /// Authored id of an `engine.Formation` entity this agent takes a slot in (overrides `target`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formation: Option<String>,
    /// Increment from a native callback to request a new route from the current pose.
    pub repath: u64,
}
impl Default for CrowdAgent {
    fn default() -> Self {
        Self {
            navmesh: None,
            target: None,
            radius: 0.4,
            max_speed: 2.,
            arrival_radius: 0.1,
            formation: None,
            repath: 0,
        }
    }
}
/// Shape of a [`NavigationObstacle`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObstacleShape {
    /// A box.
    #[default]
    Box,
    /// A vertical cylinder.
    Cylinder,
}
/// Runtime navmesh carving obstacle centred on the entity's world position (axis aligned; entity
/// rotation and scale are ignored).
///
///
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct NavigationObstacle {
    /// The navmesh to carve.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navmesh: Option<String>,
    /// Box or cylinder.
    pub shape: ObstacleShape,
    /// Box half sizes (x, y, z).
    pub half_extents: [f32; 3],
    /// Cylinder radius.
    pub radius: f32,
    /// Cylinder half height.
    pub half_height: f32,
    /// Whether the obstacle carves.
    pub enabled: bool,
}
impl Default for NavigationObstacle {
    fn default() -> Self {
        Self {
            navmesh: None,
            shape: ObstacleShape::Box,
            half_extents: [0.5; 3],
            radius: 0.5,
            half_height: 1.,
            enabled: true,
        }
    }
}
/// Off-mesh connection from the entity's world position to `end` (world space).
///
///
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct OffMeshLink {
    /// The navmesh the link belongs to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navmesh: Option<String>,
    /// End of the link, in world space.
    pub end: [f32; 3],
    /// Cost in polygon-hop units.
    pub cost: f32,
    /// Whether the link can be crossed both ways.
    pub bidirectional: bool,
    /// Whether the link is used.
    pub enabled: bool,
    /// Largest distance from an end to the navmesh.
    pub snap_distance: f32,
}
impl Default for OffMeshLink {
    fn default() -> Self {
        Self {
            navmesh: None,
            end: [0.; 3],
            cost: 1.,
            bidirectional: true,
            enabled: true,
            snap_distance: 1.,
        }
    }
}
/// Slot layout for `engine.CrowdAgent`s whose `formation` names this entity. Anchored to the
/// entity's position, or to the crowd agent entity named by `leader`.
///
///
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Formation {
    /// The navmesh of the formation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub navmesh: Option<String>,
    /// `[right, forward]` offsets in metres.
    pub slots: Vec<[f32; 2]>,
    /// Authored id of the crowd agent the slots follow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leader: Option<String>,
    /// Heading of the formation.
    pub yaw: f32,
    /// Turn the slots with the leader's heading.
    pub follow_heading: bool,
}
impl Default for Formation {
    fn default() -> Self {
        Self {
            navmesh: None,
            slots: vec![],
            leader: None,
            yaw: 0.,
            follow_heading: false,
        }
    }
}
/// `engine.AnimationGraphPlayer`: plays an animation graph.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AnimationGraphPlayer {
    /// The animation graph asset.
    pub graph: String,
    /// The animation rig asset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rig: Option<String>,
    /// Authored ids of the entities the graph animates.
    pub bindings: Vec<String>,
    /// Values of the graph parameters.
    pub parameters: BTreeMap<String, Value>,
}
/// `engine.MorphWeights`: authored morph target weights of one primitive.
#[derive(Component, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MorphWeights {
    /// The model asset.
    pub model: String,
    /// Index of the mesh node.
    pub mesh_node: usize,
    /// Index of the primitive within the mesh.
    pub primitive: usize,
    /// Empty selects the imported node defaults, then mesh defaults.
    pub weights: Vec<f32>,
}
/// `engine.MorphPlayer`: plays the morph weight channel of a model clip.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MorphPlayer {
    /// Clip index in the retained model. Only its weight channel for this node is used.
    pub clip: usize,
    /// Native code can seek by changing this value, even while paused.
    pub time: f32,
    /// Playback speed multiplier.
    pub speed: f32,
    /// Whether the clip repeats.
    pub looping: bool,
    /// Whether time advances.
    pub playing: bool,
}
impl Default for MorphPlayer {
    fn default() -> Self {
        Self {
            clip: 0,
            time: 0.,
            speed: 1.,
            looping: true,
            playing: true,
        }
    }
}

/// Prefab entity references include every node binding, not only skeleton joints.
pub fn remap_animation_bindings(value: &mut Value, ids: &BTreeMap<String, String>) {
    if let Some(bindings) = value.get_mut("bindings").and_then(Value::as_array_mut) {
        for binding in bindings {
            if let Some(mapped) = binding.as_str().and_then(|id| ids.get(id)) {
                *binding = Value::String(mapped.clone());
            }
        }
    }
}
