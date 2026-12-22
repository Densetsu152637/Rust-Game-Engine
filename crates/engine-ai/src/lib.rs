//! Pure AI runtimes for the engine, independent of any ECS or renderer.
//!
//! * [`blackboard`]: typed key/value store with change notifications.
//! * [`behavior_tree`]: the `behavior_tree` graph kind, compiler and executor.
//! * [`env_query`]: EQS-like environment queries (generators, tests, scoring).
//! * [`perception`]: sight, hearing and damage stimuli with per-perceiver memory.
//! * [`smart_object`]: slots agents claim, occupy and release.
//! * [`state_tree`]: the `state_tree` graph kind, compiler and executor.
//! * [`rng`]: the deterministic generator every AI decision must use.
//!
//! Every runtime is a pure function of authored data, its inputs and `dt`; games embed it
//! through a host trait (see `engine-project` for the ECS binding).
//!
//! # Example
//!
//! ```
//! use engine_ai::{BbValue, Blackboard, BlackboardError};
//! use engine_graph::{GraphVariable, PortType};
//!
//! let mut board = Blackboard::from_variables(&[GraphVariable {
//!     name: "health".into(),
//!     ty: PortType::Float,
//!     default: None,
//!     description: String::new(),
//! }])?;
//! assert!(board.set("health", BbValue::Int(3))?);
//! assert_eq!(board.get("health"), Some(&BbValue::Float(3.0)));
//! assert_eq!(
//!     board.clear("mana"),
//!     Err(BlackboardError::UnknownKey("mana".into()))
//! );
//! # Ok::<(), BlackboardError>(())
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
pub mod behavior_tree;
pub mod blackboard;
pub mod env_query;
pub mod perception;
pub mod rng;
pub mod smart_object;
pub mod state_tree;

pub use blackboard::{BbValue, Blackboard, BlackboardError};
pub use rng::SplitMix64;
