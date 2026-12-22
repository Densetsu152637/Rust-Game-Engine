//! Authored accessibility overrides of a UI node, with the roles and live-region
//! politeness they name.
use crate::{
    Result,
    ui_tree::{UiNode, root::invalid, widget::MAX_UI_LABEL},
};
use serde::{Deserialize, Serialize};

/// Bytes of an authored accessible description.
pub const MAX_ACCESS_DESCRIPTION: usize = 1024;

/// Semantic role, mapped from the widget kind (or `UiAccessibility::role`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessRole {
    /// The application window; only the tree root has it.
    Window,
    Group,
    Label,
    Heading,
    Image,
    Button,
    Link,
    CheckBox,
    Switch,
    Slider,
    ProgressBar,
    TextInput,
    MultilineTextInput,
    PasswordInput,
    ComboBox,
    ListBox,
    ListBoxOption,
    List,
    ListItem,
    ScrollView,
    TabList,
    Tab,
    TabPanel,
    Dialog,
    Alert,
    Status,
    Region,
}

/// Live-region politeness: how eagerly changes are announced.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum AccessLive {
    #[default]
    Off,
    Polite,
    Assertive,
}

/// Authored accessibility overrides of a `UiNode` (`UiNode.accessibility`).
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct UiAccessibility {
    /// Accessible name; replaces the name derived from the widget text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Accessible description; the tooltip text is used when absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Role replacing the one mapped from the widget kind.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<AccessRole>,
    /// Keep the node and its subtree out of the accessibility tree.
    #[serde(skip_serializing_if = "is_false")]
    pub hidden: bool,
    /// Announce changes of the node's name or value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live: Option<AccessLive>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl UiAccessibility {
    pub(crate) fn text_bytes(&self) -> usize {
        self.label.as_ref().map_or(0, String::len)
            + self.description.as_ref().map_or(0, String::len)
    }

    pub(crate) fn validate(&self, id: &str) -> Result<()> {
        let bad = |why: &str| Err(invalid(format!("{why} on UI node {id}")));
        let clean = |s: &str| !s.chars().any(|c| c.is_control() && c != '\n');
        if self
            .label
            .as_ref()
            .is_some_and(|s| s.len() > MAX_UI_LABEL || !clean(s))
        {
            return bad("Accessibility label too long or invalid");
        }
        if self
            .description
            .as_ref()
            .is_some_and(|s| s.len() > MAX_ACCESS_DESCRIPTION || !clean(s))
        {
            return bad("Accessibility description too long or invalid");
        }
        if self.role == Some(AccessRole::Window) {
            return bad("The window role cannot be assigned to a node");
        }
        Ok(())
    }
}

impl UiNode {
    /// Set the accessible name.
    pub fn with_access_label(mut self, label: impl Into<String>) -> Self {
        self.accessibility
            .get_or_insert_with(Default::default)
            .label = Some(label.into());
        self
    }
    /// Set the accessible description.
    pub fn with_access_description(mut self, description: impl Into<String>) -> Self {
        self.accessibility
            .get_or_insert_with(Default::default)
            .description = Some(description.into());
        self
    }
    /// Replace the role mapped from the widget kind.
    pub fn with_access_role(mut self, role: AccessRole) -> Self {
        self.accessibility.get_or_insert_with(Default::default).role = Some(role);
        self
    }
    /// Make changes of this node announced.
    pub fn with_access_live(mut self, live: AccessLive) -> Self {
        self.accessibility.get_or_insert_with(Default::default).live = Some(live);
        self
    }
    /// Keep the node and its subtree out of the accessibility tree.
    pub fn access_hidden(mut self) -> Self {
        self.accessibility
            .get_or_insert_with(Default::default)
            .hidden = true;
        self
    }
}
