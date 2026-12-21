//! Deterministic authored timelines. Scene bindings and their authority belong to the host.
//!
//! Author a [`Timeline`] of property [`Track`]s, camera cuts and event markers, compile it
//! for a number of host bindings into a [`CompiledTimeline`], and drive it with a
//! [`Player`] that reports the markers each advance or seek crosses. Fallible functions
//! return [`Result`] with this crate's [`Error`].
//!
//! ```
//! use engine_sequencer::{Marker, Player, Timeline};
//! use std::sync::Arc;
//!
//! # fn main() -> engine_sequencer::Result<()> {
//! let timeline = Timeline {
//!     duration: 2.,
//!     events: vec![Marker {
//!         time: 1.,
//!         id: "door".into(),
//!     }],
//!     ..Default::default()
//! };
//! let mut player = Player::new(Arc::new(timeline.compile(1)?));
//! player.play();
//! let crossed = player.advance(1.5)?;
//! assert_eq!(crossed[0].marker.id, "door");
//! # Ok(())
//! # }
//! ```
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

mod clock;
mod error;
mod timeline;
pub use clock::{Direction, EventCrossing, Player, SeekEvents, State};
pub use error::{Error, Result};
pub use timeline::{
    CameraCut, Channel, CompiledTimeline, Key, MAX_BINDINGS, Marker, Property, Sample, Sampling,
    Timeline, Track, Value,
};
