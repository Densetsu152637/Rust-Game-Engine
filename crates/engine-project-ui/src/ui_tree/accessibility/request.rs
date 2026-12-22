//! Requests from assistive technologies, their outcomes and the per-`GameUi` state.
use super::{AccessId, AccessTree};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// An action an assistive technology asks for. Applied on the next UI tick
/// through the same code as keyboard and pointer input, so the same widget
/// events fire.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiAccessAction {
    Focus,
    Click,
    Increment,
    Decrement,
    SetNumeric(f64),
    SetText(String),
    Expand,
    Collapse,
    ScrollIntoView,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiAccessRequest {
    pub target: AccessId,
    pub action: UiAccessAction,
}

/// What became of a request.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiAccessStatus {
    /// Applied (or already in the requested state).
    Applied,
    /// No such visible node.
    NotFound,
    /// The node exists but cannot take input now (disabled, or beneath a modal).
    Blocked,
    /// The widget does not support the action.
    Unsupported,
    /// The value was refused (out of range, too long, invalid characters).
    Rejected,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiAccessOutcome {
    pub request: UiAccessRequest,
    pub status: UiAccessStatus,
}

/// Accessibility state of a `GameUi`.
#[derive(Clone, Debug, Default)]
pub(in crate::ui_tree) struct AccessState {
    /// A platform bridge asked for the tree (an assistive technology connected).
    pub enabled: bool,
    /// The accessibility settings declare a screen reader.
    pub hint: bool,
    pub tree: Option<AccessTree>,
    pub requests: VecDeque<UiAccessRequest>,
    pub outcomes: Vec<UiAccessOutcome>,
}
