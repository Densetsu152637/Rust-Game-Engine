//! Authored `engine.Destructible3D` data, validation and the descriptor.
use crate::Result;
use crate::simulation::errors::invalid;
use bevy_ecs::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Most fragments one fracture may create.
pub const MAX_FRAGMENTS: u32 = 256;
/// Most debris bodies one pool may hold.
pub const MAX_POOL: u32 = 4096;
const MAX_MESH_VERTICES: usize = 4096;
const MAX_MESH_TRIANGLES: usize = 8192;

/// How fragment seeds are placed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FracturePattern {
    /// Seeds uniformly inside the solid.
    #[default]
    Uniform,
    /// Seeds clustered around the impact point, so fragments are smallest there.
    Impact,
}
/// How the fracture threshold is read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThresholdMode {
    /// Largest contact impulse (N*s) applied in one physics substep.
    #[default]
    Impulse,
    /// Largest contact force (N): that impulse divided by the substep length.
    Force,
}
/// What happens to debris.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecyclePolicy {
    /// Recycle the longest-lived debris first.
    #[default]
    Oldest,
    /// Recycle the smallest (by volume) debris first, oldest among equals.
    Smallest,
}
/// Closed triangle mesh in body-local, unscaled coordinates (outward counter-clockwise).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DestructibleMesh {
    /// Mesh vertices.
    pub vertices: Vec<[f32; 3]>,
    /// Mesh triangles.
    pub indices: Vec<[u32; 3]>,
}
/// How fragments behave after a fracture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DebrisSettings {
    /// Seconds a fragment lives; 0 keeps it until recycled.
    pub lifetime: f32,
    /// Linear (m/s) and angular (rad/s) speed below which a fragment is forced to sleep after
    /// `SLEEP_GRACE` seconds; 0 leaves sleeping to Rapier.
    pub sleep_velocity: f32,
    /// Most fragments alive in `pool` at once; the excess is recycled per `recycle`.
    pub max_active: u32,
    /// Recycle policy.
    pub recycle: RecyclePolicy,
    /// Debris sharing a pool name share its `max_active` cap.
    pub pool: String,
    /// Fraction (0..=1) of the body's linear and angular velocity fragments inherit.
    pub inherit_velocity: f32,
    /// Outward speed (m/s) added to each fragment; the mass-weighted mean is removed so the
    /// scatter adds no net linear momentum.
    pub scatter_speed: f32,
    /// Fragment density in kg/m^3; omitted keeps the body's total mass.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub density: Option<f32>,
}
impl Default for DebrisSettings {
    fn default() -> Self {
        Self {
            lifetime: 10.,
            sleep_velocity: 0.1,
            max_active: 128,
            recycle: RecyclePolicy::Oldest,
            pool: "default".into(),
            inherit_velocity: 1.,
            scatter_speed: 1.,
            density: None,
        }
    }
}
/// Authored destructible 3D body. Requires `engine.PhysicsBody3D` (box or convex hull, or an
/// authored closed `mesh`). `threshold` and `health` decide when it fractures.
#[derive(Component, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Destructible3D {
    /// Fracture pattern.
    pub pattern: FracturePattern,
    /// Seeds, and so Voronoi pieces, 2..=256.
    pub fragment_count: u32,
    /// Fracture seed.
    pub seed: u64,
    /// Body-local (unscaled) impact point for the `impact` pattern when no contact point is
    /// known (pre-fracture, or no contact data).
    pub impact_point: [f32; 3],
    /// Radius in meters of the impact seed cluster.
    pub impact_radius: f32,
    /// Closed mesh to fracture instead of the body shape.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mesh: Option<DestructibleMesh>,
    /// Contact load that fractures the body, per `threshold_mode`.
    pub threshold: f32,
    /// How `threshold` is read.
    pub threshold_mode: ThresholdMode,
    /// Accumulated damage that fractures the body; omitted disables damage accumulation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub health: Option<f32>,
    /// Per-substep contact impulse (N*s) below which no damage accumulates (resting contact).
    pub damage_floor: f32,
    /// Compute and cache the fragments at scene load instead of at fracture time.
    pub prefracture: bool,
    /// Debris settings.
    pub debris: DebrisSettings,
}
impl Default for Destructible3D {
    fn default() -> Self {
        Self {
            pattern: FracturePattern::Uniform,
            fragment_count: 12,
            seed: 1,
            impact_point: [0.; 3],
            impact_radius: 0.5,
            mesh: None,
            threshold: 50.,
            threshold_mode: ThresholdMode::Impulse,
            health: None,
            damage_floor: 1.,
            prefracture: false,
            debris: DebrisSettings::default(),
        }
    }
}
fn finite_in(value: f32, min: f32, max: f32) -> bool {
    value.is_finite() && (min..=max).contains(&value)
}
impl Destructible3D {
    /// Bounds for every authored value.
    ///
    /// # Errors
    /// Returns `simulation.invalid` when a value is out of range.
    pub fn check(&self) -> Result<()> {
        let bad = |message: &str| Err(invalid(format!("engine.Destructible3D: {message}")));
        if !(2..=MAX_FRAGMENTS).contains(&self.fragment_count) {
            return bad("fragment_count must be 2..=256");
        }
        if self.impact_point.iter().any(|v| !finite_in(*v, -1e6, 1e6))
            || !finite_in(self.impact_radius, 1e-4, 1e6)
        {
            return bad("impact_point must be finite and impact_radius in 0.0001..=1e6");
        }
        if !finite_in(self.threshold, 1e-6, 1e9) {
            return bad("threshold must be in 0.000001..=1e9");
        }
        if self.health.is_some_and(|h| !finite_in(h, 1e-6, 1e12))
            || !finite_in(self.damage_floor, 0., 1e9)
        {
            return bad("health must be in 0.000001..=1e12 and damage_floor in 0..=1e9");
        }
        let d = &self.debris;
        if !finite_in(d.lifetime, 0., 86_400.)
            || !finite_in(d.sleep_velocity, 0., 100.)
            || !finite_in(d.inherit_velocity, 0., 1.)
            || !finite_in(d.scatter_speed, 0., 1000.)
            || d.density.is_some_and(|v| !finite_in(v, 0.000001, 10_000.))
        {
            return bad(
                "debris lifetime, sleep_velocity, inherit_velocity, scatter_speed or density out of range",
            );
        }
        if !(1..=MAX_POOL).contains(&d.max_active) || d.max_active < self.fragment_count {
            return bad("debris.max_active must be fragment_count..=4096");
        }
        if d.pool.is_empty() || d.pool.len() > 64 {
            return bad("debris.pool must be 1..=64 characters");
        }
        if let Some(mesh) = &self.mesh
            && (mesh.vertices.len() < 4
                || mesh.vertices.len() > MAX_MESH_VERTICES
                || mesh.indices.len() < 4
                || mesh.indices.len() > MAX_MESH_TRIANGLES
                || mesh
                    .vertices
                    .iter()
                    .flatten()
                    .any(|v| !finite_in(*v, -1e6, 1e6))
                || mesh
                    .indices
                    .iter()
                    .flatten()
                    .any(|&i| i as usize >= mesh.vertices.len()))
        {
            return bad("mesh needs 4..=4096 finite vertices and 4..=8192 in-range triangles");
        }
        Ok(())
    }
}

/// Descriptor of `engine.Destructible3D`.
#[allow(clippy::expect_used)] // Invariant: built-in default values always serialize.
pub(crate) fn descriptor() -> crate::ComponentDescriptor {
    let vector3 = json!({"type":"array","items":{"type":"number"},"minItems":3,"maxItems":3});
    let number = |min: f64, max: f64, doc: &str| json!({"type":"number","minimum":min,"maximum":max,"description":doc});
    let debris = json!({"type":"object","additionalProperties":false,"properties":{
        "lifetime":number(0., 86400., "Seconds a fragment lives; 0 keeps it until recycled."),
        "sleep_velocity":number(0., 100., "Speed (m/s, rad/s) below which fragments are forced to sleep; 0 disables."),
        "max_active":{"type":"integer","minimum":1,"maximum":MAX_POOL,"description":"Most fragments alive in the pool; must be at least fragment_count."},
        "recycle":{"type":"string","enum":["oldest","smallest"]},
        "pool":{"type":"string","minLength":1,"maxLength":64,"description":"Debris pool name; pools share max_active."},
        "inherit_velocity":number(0., 1., "Fraction of the body's velocity the fragments inherit."),
        "scatter_speed":number(0., 1000., "Outward speed added to fragments (m/s); adds no net momentum."),
        "density":{"type":"number","minimum":0.000001,"maximum":10000,"description":"Fragment density in kg/m^3; omitted keeps the body mass."}
    }});
    let mesh = json!({"type":"object","additionalProperties":false,"properties":{
        "vertices":{"type":"array","maxItems":MAX_MESH_VERTICES,"items":vector3},
        "indices":{"type":"array","maxItems":MAX_MESH_TRIANGLES,"items":{"type":"array","minItems":3,"maxItems":3,
            "items":{"type":"integer","minimum":0,"maximum":MAX_MESH_VERTICES - 1}}}
    },"description":"Closed outward-wound triangle mesh in body-local unscaled coordinates, fractured instead of the body shape."});
    crate::ComponentDescriptor {
        name: "engine.Destructible3D".into(),
        version: 1,
        schema: json!({"type":"object","additionalProperties":false,"properties":{
            "pattern":{"type":"string","enum":["uniform","impact"]},
            "fragment_count":{"type":"integer","minimum":2,"maximum":MAX_FRAGMENTS,"description":"Voronoi seeds, and so pieces."},
            "seed":{"type":"integer","minimum":0,"description":"Deterministic seed generator seed."},
            "impact_point":vector3,
            "impact_radius":number(0.0001, 1e6, "Radius of the impact seed cluster in meters."),
            "mesh":mesh,
            "threshold":number(0.000001, 1e9, "Contact load that fractures the body (N*s per substep, or N in force mode)."),
            "threshold_mode":{"type":"string","enum":["impulse","force"]},
            "health":number(0.000001, 1e12, "Accumulated damage that fractures the body; omitted disables damage."),
            "damage_floor":number(0., 1e9, "Per-substep contact impulse below which no damage accumulates."),
            "prefracture":{"type":"boolean","description":"Compute and cache fragments at load instead of at fracture time."},
            "debris":debris
        }}),
        defaults: serde_json::to_value(Destructible3D::default()).expect("finite defaults"),
        requires: vec!["engine.PhysicsBody3D".into()],
        entity_references: vec![],
        data_only: false,
    }
}
