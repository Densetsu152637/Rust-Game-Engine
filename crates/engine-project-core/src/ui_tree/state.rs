//! Interaction flags that selectors match and the interaction pass computes.

/// Per-node interaction flags, recomputed every tick, for styling and
/// accessibility layers. Nodes with no flag set are not stored.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UiStateFlags(pub u8);

impl UiStateFlags {
    pub const HOVERED: Self = Self(1);
    pub const PRESSED: Self = Self(2);
    pub const FOCUSED: Self = Self(4);
    pub const DISABLED: Self = Self(8);
    pub const CHECKED: Self = Self(16);
    /// Dropdown popup or modal dialog open.
    pub const OPEN: Self = Self(32);
    /// Selected list item, dropdown option row or tab panel owner.
    pub const SELECTED: Self = Self(64);

    pub fn contains(self, flag: Self) -> bool {
        self.0 & flag.0 == flag.0
    }
    pub fn insert(&mut self, flag: Self) {
        self.0 |= flag.0;
    }
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
    pub fn hovered(self) -> bool {
        self.contains(Self::HOVERED)
    }
    pub fn pressed(self) -> bool {
        self.contains(Self::PRESSED)
    }
    pub fn focused(self) -> bool {
        self.contains(Self::FOCUSED)
    }
    pub fn disabled(self) -> bool {
        self.contains(Self::DISABLED)
    }
    pub fn checked(self) -> bool {
        self.contains(Self::CHECKED)
    }
    pub fn open(self) -> bool {
        self.contains(Self::OPEN)
    }
}
