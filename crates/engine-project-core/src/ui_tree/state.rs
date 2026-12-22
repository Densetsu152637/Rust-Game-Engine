//! Interaction flags that selectors match and the interaction pass computes.

/// Per-node interaction flags, recomputed every tick, for styling and
/// accessibility layers. Nodes with no flag set are not stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UiStateFlags(pub u8);

impl UiStateFlags {
    /// The pointer is over the node.
    pub const HOVERED: Self = Self(1);
    /// The node is pressed.
    pub const PRESSED: Self = Self(2);
    /// The node has keyboard focus.
    pub const FOCUSED: Self = Self(4);
    /// The node or an ancestor is disabled.
    pub const DISABLED: Self = Self(8);
    /// The toggle is on.
    pub const CHECKED: Self = Self(16);
    /// Dropdown popup or modal dialog open.
    pub const OPEN: Self = Self(32);
    /// Selected list item, dropdown option row or tab panel owner.
    pub const SELECTED: Self = Self(64);

    /// Whether every bit of `flag` is set.
    pub fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }
    /// Sets the bits of `flag`.
    pub fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }
    /// Whether no flag is set.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    /// Whether [`Self::HOVERED`] is set.
    pub fn hovered(self) -> bool {
        self.contains(Self::HOVERED)
    }
    /// Whether [`Self::PRESSED`] is set.
    pub fn pressed(self) -> bool {
        self.contains(Self::PRESSED)
    }
    /// Whether [`Self::FOCUSED`] is set.
    pub fn focused(self) -> bool {
        self.contains(Self::FOCUSED)
    }
    /// Whether [`Self::DISABLED`] is set.
    pub fn disabled(self) -> bool {
        self.contains(Self::DISABLED)
    }
    /// Whether [`Self::CHECKED`] is set.
    pub fn checked(self) -> bool {
        self.contains(Self::CHECKED)
    }
    /// Whether the open flag is set.
    pub fn open(self) -> bool {
        self.contains(Self::OPEN)
    }
}
