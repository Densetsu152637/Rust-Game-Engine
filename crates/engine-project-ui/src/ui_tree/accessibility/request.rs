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
    /// Move focus to the target.
    Focus,
    /// Activate the target.
    Click,
    /// Step its value up.
    Increment,
    /// Step its value down.
    Decrement,
    /// Set its numeric value.
    SetNumeric(f64),
    /// Set its text.
    SetText(String),
    /// Set anchor and caret independently in Unicode scalar values.
    SetTextSelection {
        /// Fixed end of the selection.
        anchor: u32,
        /// Moving end of the selection.
        caret: u32,
    },
    /// Open it.
    Expand,
    /// Close it.
    Collapse,
    /// Scroll it into view.
    ScrollIntoView,
}

/// An action an assistive technology asks a node to do.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiAccessRequest {
    /// The node to act on.
    pub target: AccessId,
    /// What to do.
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

/// A handled [`UiAccessRequest`] and what came of it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UiAccessOutcome {
    /// The request.
    pub request: UiAccessRequest,
    /// What came of it.
    pub status: UiAccessStatus,
}

/// Accessibility state of a `GameUi`.
#[derive(Clone, Debug, Default)]
pub(in crate::ui_tree) struct AccessState {
    /// A platform bridge asked for the tree (an assistive technology connected).
    pub enabled: bool,
    /// The accessibility settings declare a screen reader.
    pub hint: bool,
    /// The tree built by the last tick that built one.
    pub tree: Option<AccessTree>,
    /// Requests waiting for the next tick.
    pub requests: VecDeque<UiAccessRequest>,
    /// Outcomes of handled requests.
    pub outcomes: Vec<UiAccessOutcome>,
}
