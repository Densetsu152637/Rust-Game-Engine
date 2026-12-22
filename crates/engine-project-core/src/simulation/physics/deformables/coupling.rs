//! Rigid coupling controls of the authored deformables, and their shared validation and
//! schema helpers.
use crate::Result;
use crate::simulation::errors::invalid;
use serde_json::{Value, json};

/// Rigid coupling controls shared by the three components.
#[derive(Clone, Copy, Debug)]
#[doc(hidden)]
pub struct Coupling {
    /// Apply reaction impulses to dynamic rigid bodies.
    pub two_way: bool,
    /// Multiplier on the reaction impulses.
    pub scale: f32,
    /// Layer mask of the colliding rigid bodies.
    pub mask: u32,
}
impl Coupling {
    pub(super) fn validate(&self, name: &str) -> Result<()> {
        check(
            name,
            &[(
                self.scale.is_finite() && (0. ..=100.).contains(&self.scale),
                "coupling_scale (0..=100)",
            )],
        )
    }
}
pub(super) fn bad<T>(name: &str, what: &str) -> Result<T> {
    Err(invalid(format!("{name}: {what}")))
}
/// Fails naming the first violated bound.
pub(super) fn check(name: &str, checks: &[(bool, &str)]) -> Result<()> {
    match checks.iter().find(|(ok, _)| !ok) {
        Some((_, what)) => bad(name, &format!("invalid {what}")),
        None => Ok(()),
    }
}
pub(super) fn number(min: f64, max: f64, doc: &str) -> Value {
    json!({"type":"number","minimum":min,"maximum":max,"description":doc})
}
pub(super) fn vector(n: usize) -> Value {
    json!({"type":"array","items":{"type":"number"},"minItems":n,"maxItems":n})
}
pub(super) fn coupling_schema(properties: &mut Value) {
    properties["two_way"] = json!({"type":"boolean",
        "description":"Apply reaction impulses to dynamic rigid bodies; off keeps one-way collision."});
    properties["coupling_scale"] = number(0., 100., "Multiplier on the reaction impulses.");
    properties["collision_mask"] = json!({"type":"integer","minimum":0,"maximum":4294967295u64,
        "description":"Rigid bodies whose material layer shares a bit with this mask collide."});
}
