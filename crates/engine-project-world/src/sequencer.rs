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

/// A playback control sent to one [`SequencePlayer`] through [`command`].
#[derive(Clone, Copy, Debug)]
pub enum Command {
    /// Starts or resumes playback.
    Play,
    /// Pauses at the current position.
    Pause,
    /// Stops and restores the fields the sequence took over.
    Stop,
    /// Jumps to a position on the timeline.
    Seek {
        /// The position to jump to.
        position: f64,
        /// Which event crossings the jump reports.
        events: SeekEvents,
    },
    /// Sets the playback speed.
    Speed(f64),
}

/// Registers `engine.SequencePlayer` and inserts the sequence resources.
///
/// # Errors
///
/// `component.schema.invalid` when the app has no project, the component is undeclared or has
/// another version or storage mode in the project, or an adapter for it is already registered.
pub fn register(app: &mut engine_core::EngineApp) -> Result<()> {
    crate::register_component::<SequencePlayer>(app, SEQUENCE_PLAYER_COMPONENT, 1)?;
    app.world_mut().init_resource::<playback::Sequences>();
    app.world_mut().init_resource::<SequenceEvents>();
    Ok(())
}
