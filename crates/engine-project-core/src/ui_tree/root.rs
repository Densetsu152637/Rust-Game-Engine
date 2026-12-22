//! The authored `engine.UiRoot` component: the root, its flat node tree and their
//! validation.
use super::{
    accessibility::component::UiAccessibility,
    binding::component::{UiBinding, validate_all},
    style::UiStyle,
    stylesheet,
    widget::{UiNavigation, UiTooltip, UiWidget},
};
use crate::{Error, Result};
use bevy_ecs::prelude::Component;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Nodes per root (natively built trees). Authored JSON is additionally bound
/// by the 64 KiB component limit; serialization omits default values, so a
/// minimal node costs about 30 bytes and a styled text button about 180.
pub const MAX_UI_NODES: usize = 1024;
/// Deepest node nesting.
pub const MAX_UI_DEPTH: usize = 64;

/// `engine.UiRoot`: one authored UI document.
#[derive(Component, Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct UiRoot {
    /// Format version; must be 1.
    pub version: u32,
    /// The nodes.
    pub tree: UiTree,
    /// Draw layer.
    pub layer: i32,
    /// Whether the root is drawn.
    pub visible: bool,
    /// Whether the root takes input.
    pub enabled: bool,
    /// Theme name for this root; unset uses `UiStyleSettings::active_theme`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Reduced-motion override for this root; unset follows the global setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reduced_motion: Option<bool>,
    /// Data bindings of widget properties to the `UiDataContext`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub bindings: Vec<UiBinding>,
}

impl Default for UiRoot {
    fn default() -> Self {
        Self {
            version: 1,
            tree: UiTree::default(),
            layer: 0,
            visible: true,
            enabled: true,
            theme: None,
            reduced_motion: None,
            bindings: vec![],
        }
    }
}

/// The node list of a root.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiTree {
    /// Sibling order is vector order, regardless of where their parent appears.
    pub nodes: Vec<UiNode>,
}

/// One UI node.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct UiNode {
    /// Node ID, unique in its root.
    pub id: String,
    /// ID of the parent node; `None` for a top-level node.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Widget kind and state.
    #[serde(skip_serializing_if = "is_container")]
    pub widget: UiWidget,
    /// Layout and paint style.
    #[serde(skip_serializing_if = "is_default_style")]
    pub style: UiStyle,
    /// Whether the node is shown.
    #[serde(skip_serializing_if = "is_true")]
    pub visible: bool,
    /// Whether the node takes input.
    #[serde(skip_serializing_if = "is_true")]
    pub enabled: bool,
    /// Class names matched by `.class` stylesheet selectors.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<String>,
    /// Hover tooltip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tooltip: Option<UiTooltip>,
    /// Keyboard and gamepad navigation.
    #[serde(skip_serializing_if = "is_default_nav")]
    pub nav: UiNavigation,
    /// Accessible name, description, role, live region and hiding overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accessibility: Option<UiAccessibility>,
}

fn is_default_nav(nav: &UiNavigation) -> bool {
    *nav == UiNavigation::default()
}
fn is_container(widget: &UiWidget) -> bool {
    *widget == UiWidget::Container
}
fn is_default_style(style: &UiStyle) -> bool {
    *style == UiStyle::DEFAULT
}
fn is_true(value: &bool) -> bool {
    *value
}

impl Default for UiNode {
    fn default() -> Self {
        Self {
            id: String::new(),
            parent: None,
            widget: UiWidget::Container,
            style: UiStyle::default(),
            visible: true,
            enabled: true,
            classes: vec![],
            tooltip: None,
            nav: UiNavigation::default(),
            accessibility: None,
        }
    }
}

/// A `ui.tree.invalid` error.
#[doc(hidden)]
pub fn invalid(message: impl Into<String>) -> Error {
    Error::new("ui.tree.invalid", message)
}

impl UiRoot {
    /// Checks the document: version, theme, tree and bindings.
    ///
    /// # Errors
    /// Returns `ui.tree.invalid` or the error of the failing node, style or binding.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(invalid("Unsupported UiRoot version"));
        }
        if self
            .theme
            .as_deref()
            .is_some_and(|t| !stylesheet::valid_name(t))
        {
            return Err(invalid("Invalid theme name"));
        }
        let hierarchy = self.tree.hierarchy()?;
        validate_all(&self.bindings, &self.tree.nodes, &hierarchy)
    }
}

impl UiRoot {
    /// The root as component JSON (`engine.UiRoot` data): default values are
    /// omitted and `f32` fields print as their shortest decimal.
    pub fn to_json(&self) -> Value {
        serde_json::to_string(self)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or(Value::Null)
    }

    /// Hex BLAKE3 digest of the component JSON; equal roots have equal
    /// hashes, so it detects stale edits.
    pub fn content_hash(&self) -> String {
        blake3::hash(&serde_json::to_vec(self).unwrap_or_default())
            .to_hex()
            .to_string()
    }
}
