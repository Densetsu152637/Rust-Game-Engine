//! What a node may be asked to do and how nodes are identified.
use serde::{Deserialize, Serialize};

/// What an assistive technology may ask a node to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessAction {
    /// Move focus to the node.
    Focus,
    /// Activate (press a button, toggle, select an item, open a dropdown).
    Click,
    /// Step a numeric value up.
    Increment,
    /// Step a numeric value down.
    Decrement,
    /// Set the numeric value of a slider or the text of a text input.
    SetValue,
    /// Select a range in a non-password input.
    SetTextSelection,
    /// Scroll the node into view.
    ScrollIntoView,
    /// Open it.
    Expand,
    /// Close it.
    Collapse,
}

/// Synthetic child of a widget node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessPart {
    /// Tab header `n` of a `Tabs` widget.
    Tab(u32),
    /// Footer button `n` of a `ModalDialog`.
    Button(u32),
    /// Option `n` of the open popup of a `Dropdown`.
    Option(u32),
    /// The option list of an open `Dropdown`.
    Popup,
}

/// Stable node identity: root ID, node ID, the virtual-list item the node
/// replicates for, and the synthetic part (tab, dialog button, option).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct AccessId {
    /// Root ID.
    pub root: String,
    /// Node ID.
    pub node: String,
    /// The virtual-list item the node replicates for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item: Option<u32>,
    /// The synthetic part of the node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub part: Option<AccessPart>,
}

impl AccessId {
    /// The window node (tree root).
    pub fn window() -> Self {
        Self {
            root: String::new(),
            node: String::new(),
            item: None,
            part: None,
        }
    }
    /// The group node of one `UiRoot`.
    pub fn root_group(root: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            node: String::new(),
            item: None,
            part: None,
        }
    }
    /// The ID of node `node` of root `root`, without item or part.
    pub fn node(root: impl Into<String>, node: impl Into<String>) -> Self {
        Self {
            root: root.into(),
            node: node.into(),
            item: None,
            part: None,
        }
    }
    /// The same ID for the synthetic `part`.
    pub fn with_part(mut self, part: AccessPart) -> Self {
        self.part = Some(part);
        self
    }
    /// The same ID for virtual-list item `item`.
    pub fn with_item(mut self, item: u32) -> Self {
        self.item = Some(item);
        self
    }
    /// Whether this is the window node: both `root` and `node` are empty.
    pub fn is_window(&self) -> bool {
        self.root.is_empty() && self.node.is_empty()
    }

    /// Deterministic 64-bit form (FNV-1a over the components) for platform
    /// APIs that need a number. The window is `1`; no other ID maps to `0` or
    /// `1`.
    pub fn numeric(&self) -> u64 {
        if self.is_window() {
            return 1;
        }
        const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
        const PRIME: u64 = 0x0000_0100_0000_01b3;
        let mut hash = OFFSET;
        let mut feed = |bytes: &[u8]| {
            for byte in bytes {
                hash ^= u64::from(*byte);
                hash = hash.wrapping_mul(PRIME);
            }
        };
        feed(self.root.as_bytes());
        feed(&[0xff]);
        feed(self.node.as_bytes());
        feed(&[0xff]);
        match self.item {
            Some(item) => {
                feed(&[1]);
                feed(&item.to_le_bytes());
            }
            None => feed(&[0]),
        }
        match self.part {
            None => feed(&[0]),
            Some(AccessPart::Tab(n)) => {
                feed(&[1]);
                feed(&n.to_le_bytes());
            }
            Some(AccessPart::Button(n)) => {
                feed(&[2]);
                feed(&n.to_le_bytes());
            }
            Some(AccessPart::Option(n)) => {
                feed(&[3]);
                feed(&n.to_le_bytes());
            }
            Some(AccessPart::Popup) => feed(&[4]),
        }
        if hash <= 1 { hash + 2 } else { hash }
    }
}
