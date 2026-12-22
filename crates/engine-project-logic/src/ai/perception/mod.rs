//! AI perception for the runtime.
//!
//! * `engine.PerceptionSensor` ([`PerceptionSensor`]): sight, hearing and damage
//!   senses, a team, and optional blackboard keys kept current on the entity's
//!   behavior tree or state tree agent.
//! * `engine.PerceptionStimulus`: what sight can see (team, aim height).
//! * `engine.PerceptionNoise`: a periodic noise at the entity position.
//! * `engine.PerceptionSettings`: the team relation table, the ray budget and the
//!   occlusion layers (one per scene).
//! * Natives: [`report_noise`], [`report_damage`], [`register_hearing_attenuation`];
//!   engine events `perception.noise` and `perception.damage` do the same.
//! * `perception.sensed` / `perception.lost` / `perception.forgotten` events and the
//!   `perception` telemetry of the runtime snapshot.
//!
//! The service runs before the tree services in the AI step, so a tree ticks with
//! the blackboard its sensor just updated. See `docs/ai-perception.md`.
use crate::Result;
use engine_core::EngineApp;
use engine_project_core::ai::perception::component;

mod host;
mod runtime;

pub use engine_project_core::ai::perception::{
    MAX_RAYS_PER_TICK, MAX_RELATIONS, Occlusion, PERCEPTION_NOISE, PERCEPTION_SENSOR,
    PERCEPTION_SETTINGS, PERCEPTION_STIMULUS, PerceptionNoise, PerceptionSensor,
    PerceptionSettings, PerceptionStimulus, SensorBlackboard, TeamRelation, descriptors,
    validate_scene,
};
pub use host::HearingHook;
pub use runtime::{
    EVENT_DAMAGE, EVENT_FORGOTTEN, EVENT_LOST, EVENT_NOISE, EVENT_SENSED, KnownStatus,
    MAX_EVENTS_PER_PERCEIVER, MAX_EVENTS_PER_TICK, MAX_PENDING, MAX_PERCEIVERS, MAX_STIMULI,
    MAX_STIMULI_PER_TICK, PerceiverStatus, PerceptionStatus, Perceptions, STATUS_MAX_PERCEIVERS,
    STATUS_MAX_RECORDS, prepare, report_damage, report_noise, status, step,
};

/// Registers the component adapters and the runtime service.
///
/// # Errors
/// `component.schema.invalid` when a component adapter cannot be registered (no project,
/// undeclared component, version mismatch or already registered).
pub fn register(app: &mut EngineApp) -> Result<()> {
    crate::register_component::<PerceptionSensor>(app, PERCEPTION_SENSOR, 1)?;
    crate::register_component::<PerceptionStimulus>(app, PERCEPTION_STIMULUS, 1)?;
    crate::register_component::<PerceptionNoise>(app, PERCEPTION_NOISE, 1)?;
    crate::register_component::<PerceptionSettings>(app, PERCEPTION_SETTINGS, 1)?;
    app.world_mut().insert_resource(Perceptions::default());
    Ok(())
}

/// Registers the hearing attenuation hook: called for every noise a listener could
/// hear, it returns the factor in `[0, 1]` applied to the noise's loudness. This is
/// the seam for occlusion-aware hearing (for example from acoustics analysis).
///
/// # Errors
/// `perception.hearing.duplicate` for a second registration and `perception.unavailable`
/// for an `app` that is not a project runtime.
pub fn register_hearing_attenuation(app: &mut EngineApp, hook: HearingHook) -> Result<()> {
    runtime::set_hearing_hook(app.world_mut(), hook)
}
