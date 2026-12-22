//! The tree data: nodes, their state and the difference between two trees.
use super::{AccessAction, AccessId, AccessLive, AccessRole};
use crate::ui::Rect;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Node value: text, or a number with its range.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessValue {
    Text(String),
    Number {
        value: f64,
        min: f64,
        max: f64,
        /// Increment of a slider; `0` for read-only values (progress bars).
        step: f64,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessStates {
    /// `Some` for checkable nodes (toggles).
    pub checked: Option<bool>,
    /// `Some` for expandable nodes (dropdowns).
    pub expanded: Option<bool>,
    /// `Some` for selectable nodes (list items, tabs, options).
    pub selected: Option<bool>,
    pub disabled: bool,
    pub focused: bool,
    pub focusable: bool,
    pub password: bool,
    pub read_only: bool,
    /// An open modal dialog.
    pub modal: bool,
}

/// Scroll position of a scroll view or virtual list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AccessScroll {
    pub offset: [f32; 2],
    pub max: [f32; 2],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccessNode {
    pub id: AccessId,
    pub role: AccessRole,
    pub name: Option<String>,
    pub description: Option<String>,
    /// Hint shown while an input is empty.
    pub placeholder: Option<String>,
    pub value: Option<AccessValue>,
    pub states: AccessStates,
    /// Border box in window logical pixels (after UI scale).
    pub bounds: Rect,
    /// Descendants outside `bounds` are clipped (scroll views, clipped nodes).
    pub clips_children: bool,
    pub actions: BTreeSet<AccessAction>,
    /// Reading order.
    pub children: Vec<AccessId>,
    pub live: AccessLive,
    /// 1-based position and set size of list items, tabs and options.
    pub position: Option<(u32, u32)>,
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
    pub root: AccessId,
    /// There was no previous tree: `nodes` is the whole tree.
    pub full: bool,
    pub nodes: Vec<AccessNode>,
    pub removed: Vec<AccessId>,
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

    pub fn root(&self) -> &AccessNode {
        &self.nodes[0]
    }
    pub fn len(&self) -> usize {
        self.nodes.len()
    }
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }
    pub fn get(&self, id: &AccessId) -> Option<&AccessNode> {
        self.index.get(id).map(|i| &self.nodes[*i])
    }
    /// The node whose 64-bit ID is `numeric` (platform action requests).
    pub fn by_numeric(&self, numeric: u64) -> Option<&AccessNode> {
        self.numeric.get(&numeric).map(|i| &self.nodes[*i])
    }
    /// First node of `root` with node ID `node` and no item or part.
    pub fn find(&self, root: &str, node: &str) -> Option<&AccessNode> {
        self.get(&AccessId::node(root, node))
    }

    /// What changed since `previous` (`None` returns the whole tree).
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
