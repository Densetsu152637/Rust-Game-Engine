//! The authored perception components.
#[doc(hidden)]
pub mod component;

pub use component::{
    MAX_RAYS_PER_TICK, MAX_RELATIONS, Occlusion, PERCEPTION_NOISE, PERCEPTION_SENSOR,
    PERCEPTION_SETTINGS, PERCEPTION_STIMULUS, PerceptionNoise, PerceptionSensor,
    PerceptionSettings, PerceptionStimulus, SensorBlackboard, TeamRelation, descriptors,
    validate_scene,
};
