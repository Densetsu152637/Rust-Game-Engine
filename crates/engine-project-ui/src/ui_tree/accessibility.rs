//! Neutral accessibility tree of the game UI (`docs/accessibility.md`).
//!
//! The tree is plain data built from the laid-out UI: one [`AccessNode`] per
//! visible widget (plus synthetic nodes for tabs, dropdown options and dialog
//! buttons) with a role, name, description, value, states, window-space
//! bounds, supported actions and ordered children. It knows nothing about a
//! platform API; the desktop host converts it (`engine-desktop`, AccessKit).
//!
//! Node IDs are stable across ticks: [`AccessId`] is the root ID plus the node
//! ID (plus the virtual-list item or the synthetic part), hashed to a 64-bit
//! number only when a platform needs one. [`AccessTree::diff`] compares two
//! trees so a host only sends the nodes that changed.

mod build;
mod describe;
mod id;
mod parts;
mod request;
mod subtree;
mod tree;

pub use engine_project_core::ui_tree::accessibility::{
    AccessLive, AccessRole, MAX_ACCESS_DESCRIPTION, UiAccessibility,
};
pub use id::{AccessAction, AccessId, AccessPart};
pub use request::{UiAccessAction, UiAccessOutcome, UiAccessRequest, UiAccessStatus};
pub use tree::{AccessNode, AccessScroll, AccessStates, AccessTree, AccessUpdate, AccessValue};

pub(super) use build::AccessInput;
pub(super) use request::AccessState;

/// Pending assistive-technology action requests per tick.
pub const MAX_ACCESS_REQUESTS: usize = 64;
/// Bytes of a name composed from descendants.
pub const MAX_ACCESS_NAME: usize = 1024;
/// Outcomes retained for [`GameUi::take_access_outcomes`](super::GameUi::take_access_outcomes).
pub const MAX_ACCESS_OUTCOMES: usize = 64;
