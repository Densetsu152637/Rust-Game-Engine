//! Authored cinematic timelines with explicit scene pose authority.
mod authority;
mod origin;
mod playback;
use crate::Result;
use bevy_ecs::prelude::*;
use engine_sequencer::Player;
pub(crate) use origin::{RootRebase, RootRebases};
pub(crate) use playback::origin_shifted;
use serde::Serialize;
use serde_json::json;
use std::collections::BTreeSet;

use engine_project_core::sequencer::component::{invalid, mapped};
pub use engine_project_core::sequencer::{
    SEQUENCE_PLAYER_COMPONENT, SequencePlayer, descriptor, validate_component,
};
pub use engine_sequencer::{Direction, EventCrossing, Property, SeekEvents, State};
pub use playback::{
    SequenceEvent, SequenceEvents, SequenceStatus, command, prepare, reset, status, step,
};

#[derive(Clone, Copy, Debug)]
pub enum Command {
    Play,
    Pause,
    Stop,
    Seek { position: f64, events: SeekEvents },
    Speed(f64),
}

pub fn register(app: &mut engine_core::EngineApp) -> Result<()> {
    crate::register_component::<SequencePlayer>(app, SEQUENCE_PLAYER_COMPONENT, 1)?;
    app.world_mut().init_resource::<playback::Sequences>();
    app.world_mut().init_resource::<SequenceEvents>();
    Ok(())
}
