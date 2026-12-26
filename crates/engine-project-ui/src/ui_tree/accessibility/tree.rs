//! The tree data: nodes, their state and the difference between two trees.
use super::{AccessAction, AccessId, AccessLive, AccessRole};
use crate::ui::Rect;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Node value: text, or a number with its range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessValue {
    /// A text value.
    Text(String),
    /// A number with its range.
    Number {
        /// Current value.
        value: f64,
        /// Smallest value.
        min: f64,
        /// Largest value.
        max: f64,
        /// Increment of a slider; `0` for read-only values (progress bars).
        step: f64,
    },
}

/// State flags of a node.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessStates {
    /// `Some` for checkable nodes (toggles).
    pub checked: Option<bool>,
    /// `Some` for expandable nodes (dropdowns).
    pub expanded: Option<bool>,
    /// `Some` for selectable nodes (list items, tabs, options).
    pub selected: Option<bool>,
    /// The node is disabled.
    pub disabled: bool,
    /// The node has focus.
    pub focused: bool,
    /// The node can take focus.
    pub focusable: bool,
    /// The node is a password field.
    pub password: bool,
    /// The node's value cannot be edited.
    pub read_only: bool,
    /// An open modal dialog.
    pub modal: bool,
}

/// Scroll position of a scroll view or virtual list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccessScroll {
    /// Current scroll offset.
    pub offset: [f32; 2],
    /// Largest scroll offset.
    pub max: [f32; 2],
}

/// One node of the accessibility tree.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccessNode {
    /// Stable identity of the node.
    pub id: AccessId,
    /// What the node is.
    pub role: AccessRole,
    /// Accessible name.
    pub name: Option<String>,
    /// Accessible description.
    pub description: Option<String>,
    /// Hint shown while an input is empty.
    pub placeholder: Option<String>,
    /// The node's value.
    pub value: Option<AccessValue>,
    /// Anchor and caret in Unicode scalar values, absent for passwords.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_selection: Option<(u32, u32)>,
    /// State flags.
    pub states: AccessStates,
    /// Border box in window logical pixels (after UI scale).
    pub bounds: Rect,
    /// Descendants outside `bounds` are clipped (scroll views, clipped nodes).
    pub clips_children: bool,
    /// The actions the node accepts.
    pub actions: BTreeSet<AccessAction>,
    /// Reading order.
    pub children: Vec<AccessId>,
    /// How changes are announced.
    pub live: AccessLive,
    /// 1-based position and set size of list items, tabs and options.
    pub position: Option<(u32, u32)>,
    /// Scroll position of a scrollable node.
    pub scroll: Option<AccessScroll>,
}

impl AccessNode {
    pub(super) fn new(id: AccessId, role: AccessRole) -> Self {
        Self {
            id,
            role,
            name: None,
            description: None,
            placeholder: None,
            value: None,
            text_selection: None,
            states: AccessStates::default(),
            bounds: Rect::default(),
            clips_children: false,
            actions: BTreeSet::new(),
            children: vec![],
            live: AccessLive::Off,
            position: None,
            scroll: None,
        }
    }
}

/// The accessibility tree after one UI tick: nodes in pre-order (parents
/// before children, siblings in reading order).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccessTree {
    /// The nodes, the window node first.
    pub nodes: Vec<AccessNode>,
    /// The focused node; the window root when no UI node has focus.
    pub focus: AccessId,
    /// The open modal dialog that hides everything else, if any.
    pub modal: Option<AccessId>,
    /// IDs dropped because their 64-bit form collided with an earlier node
    /// (probability about 2^-64 per pair; counted, never silently merged).
    pub dropped: u32,
    #[serde(skip)]
    index: BTreeMap<AccessId, usize>,
    #[serde(skip)]
    numeric: BTreeMap<u64, usize>,
}

impl Default for AccessTree {
    /// A window with no content.
    fn default() -> Self {
        Self::assemble(
            vec![AccessNode::new(AccessId::window(), AccessRole::Window)],
            AccessId::window(),
            None,
            0,
        )
    }
}

/// Changes between two trees: only nodes whose data changed (or that are new)
/// are carried, plus the removed IDs and the focus.
#[derive(Clone, Debug, PartialEq)]
pub struct AccessUpdate {
    /// The window node.
    pub root: AccessId,
    /// There was no previous tree: `nodes` is the whole tree.
    pub full: bool,
    /// The new or changed nodes.
    pub nodes: Vec<AccessNode>,
    /// IDs of the nodes that went away.
    pub removed: Vec<AccessId>,
    /// The focused node.
    pub focus: AccessId,
}

impl AccessTree {
    pub(super) fn assemble(
        nodes: Vec<AccessNode>,
        focus: AccessId,
        modal: Option<AccessId>,
        dropped: u32,
    ) -> Self {
        let index = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.clone(), i))
            .collect();
        let numeric = nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (n.id.numeric(), i))
            .collect();
        Self {
            nodes,
            focus,
            modal,
            dropped,
            index,
            numeric,
        }
    }

    /// The first node, the window.
    ///
    /// # Panics
    ///
    /// When `nodes` is empty.
    pub fn root(&self) -> &AccessNode {
        &self.nodes[0]
    }
    /// The number of nodes.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    /// Whether the tree has no nodes.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
    /// The node with `id`.
    ///
    /// # Panics
    ///
    /// When `nodes` was shortened after the tree was built, leaving the index of `id`
    /// out of range.
    pub fn get(&self, id: &AccessId) -> Option<&AccessNode> {
        self.index.get(id).map(|i| &self.nodes[*i])
    }
    /// The node whose 64-bit ID is `numeric` (platform action requests).
    ///
    /// # Panics
    ///
    /// As [`Self::get`].
    pub fn by_numeric(&self, numeric: u64) -> Option<&AccessNode> {
        self.numeric.get(&numeric).map(|i| &self.nodes[*i])
    }
    /// First node of `root` with node ID `node` and no item or part.
    ///
    /// # Panics
    ///
    /// As [`Self::get`].
    pub fn find(&self, root: &str, node: &str) -> Option<&AccessNode> {
        self.get(&AccessId::node(root, node))
    }

    /// What changed since `previous` (`None` returns the whole tree).
    ///
    /// # Panics
    ///
    /// When `nodes` is empty, or as [`Self::get`] for either tree.
    pub fn diff(&self, previous: Option<&AccessTree>) -> AccessUpdate {
        let Some(previous) = previous else {
            return AccessUpdate {
                root: self.nodes[0].id.clone(),
                full: true,
                nodes: self.nodes.clone(),
                removed: vec![],
                focus: self.focus.clone(),
            };
        };
        let nodes = self
            .nodes
            .iter()
            .filter(|n| previous.get(&n.id) != Some(*n))
            .cloned()
            .collect();
        let removed = previous
            .nodes
            .iter()
            .filter(|n| self.get(&n.id).is_none())
            .map(|n| n.id.clone())
            .collect();
        AccessUpdate {
            root: self.nodes[0].id.clone(),
            full: false,
            nodes,
            removed,
            focus: self.focus.clone(),
        }
    }
}
