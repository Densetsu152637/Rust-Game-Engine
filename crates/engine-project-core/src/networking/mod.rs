//! Document half of the networking: authored components, session settings and errors.
#[doc(hidden)]
pub mod components;
#[doc(hidden)]
pub mod errors;
#[doc(hidden)]
pub mod replica;
#[doc(hidden)]
pub mod settings;

pub use components::{
    HITBOXES_COMPONENT, HitboxShape, HitboxSpec, NAMES as COMPONENT_NAMES, NetworkHitboxes,
    NetworkReplication, NetworkSessionSettings, NetworkVoice, REPLICATION_COMPONENT, RelevanceRule,
    SESSION_COMPONENT, VOICE_COMPONENT, validate_component, validate_scene,
};
pub use replica::{NetworkReplica, REPLICA_COMPONENT, ReplicaAuthority, descriptor, descriptors};
pub use settings::{
    ConditionsConfig, NetworkMode, NetworkSessionConfig, NetworkSettings, StateKind, StateProperty,
    VoiceCodecFactory, VoiceConfig, VoiceRoutingKind, VoiceSettings,
};
