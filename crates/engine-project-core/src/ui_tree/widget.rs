//! Widget kinds and their authored state. Widget values (checked, slider
//! value, text, selection, scroll offset, dialog open) live in `UiRoot` so
//! they persist in snapshots and are editable through `component_set`.
use super::{markup::validate_markup, root::invalid, style::MAX_UI_EXTENT};
use crate::Result;
use serde::{Deserialize, Serialize};

/// Byte limit for one authored string (label text, value, markup, option).
pub const MAX_UI_TEXT: usize = 4096;
/// Byte limit for all strings of one `UiRoot`.
pub const MAX_UI_ROOT_TEXT: usize = 65536;
/// Byte limit for a widget's action name.
pub const MAX_UI_ACTION: usize = 128;
/// Largest number of dropdown options.
pub const MAX_DROPDOWN_OPTIONS: usize = 64;
/// Largest number of tabs.
pub const MAX_TABS: usize = 32;
/// Largest number of dialog buttons.
pub const MAX_DIALOG_BUTTONS: usize = 4;
/// Short strings: option, tab and dialog button labels, dialog titles.
pub const MAX_UI_LABEL: usize = 256;
/// Largest item count of a virtual list.
pub const MAX_VIRTUAL_ITEMS: u32 = 1_000_000;
/// Nodes in a virtual-list template subtree.
pub const MAX_TEMPLATE_NODES: usize = 64;
/// Replicas emitted per virtual list per layout, after overscan.
pub const MAX_VIRTUAL_VISIBLE: u32 = 256;
/// Largest scroll offset.
pub const MAX_SCROLL_OFFSET: f32 = 1.0e7;

/// How an image is fitted into its content box.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiImageFit {
    /// Fill the content box, ignoring the source aspect ratio.
    #[default]
    Stretch,
    /// Largest centred rectangle with the source aspect ratio inside the box.
    Contain,
    /// Fill the box with the source aspect ratio, cropping the UV rectangle.
    Cover,
}

/// Which axes a scroll view scrolls.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UiScrollAxes {
    /// Horizontal only.
    Horizontal,
    /// Vertical only.
    #[default]
    Vertical,
    /// Both axes.
    Both,
}

impl UiScrollAxes {
    /// Whether horizontal scrolling is enabled.
    pub fn horizontal(self) -> bool {
        matches!(self, Self::Horizontal | Self::Both)
    }
    /// Whether vertical scrolling is enabled.
    pub fn vertical(self) -> bool {
        matches!(self, Self::Vertical | Self::Both)
    }
}

const fn full_uv() -> [f32; 4] {
    [0.0, 0.0, 1.0, 1.0]
}
const fn white() -> [f32; 4] {
    [1.0; 4]
}
const fn yes() -> bool {
    true
}
const fn default_max_length() -> u32 {
    256
}
const fn default_max_visible() -> u32 {
    8
}
const fn default_bar_height() -> f32 {
    28.0
}
const fn default_overscan() -> u32 {
    1
}
const fn default_tooltip_delay() -> f32 {
    0.5
}
fn is_false(value: &bool) -> bool {
    !*value
}
fn is_zero(value: &u32) -> bool {
    *value == 0
}

/// The widget of one node and its authored state.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum UiWidget {
    /// A plain box with no content of its own.
    #[default]
    Container,
    /// A line or block of plain text.
    Label {
        /// The displayed text.
        text: String,
    },
    /// Rich-text markup kept as a plain stored string; the text backend
    /// interprets it (the bitmap backend strips `<...>` tags).
    /// A label with rich-text markup.
    RichLabel {
        /// The markup source.
        markup: String,
    },
    /// A textured rectangle.
    Image {
        /// Texture name.
        texture: String,
        /// Normalized source rectangle `[u, v, width, height]`.
        #[serde(default = "full_uv")]
        uv: [f32; 4],
        /// Color multiplied into the texture, RGBA in 0..=1.
        #[serde(default = "white")]
        tint: [f32; 4],
        /// How the image fits the content box.
        #[serde(default)]
        fit: UiImageFit,
    },
    /// A texture stretched by nine-slice.
    NineSlice {
        /// Texture name.
        texture: String,
        /// Source insets in texture pixels: left, top, right, bottom.
        slices: [f32; 4],
        /// Destination border in logical pixels; absent uses `slices`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        border: Option<[f32; 4]>,
        /// Whether the centre slice is drawn.
        #[serde(default = "yes")]
        center: bool,
        /// Color multiplied into the texture, RGBA in 0..=1.
        #[serde(default = "white")]
        tint: [f32; 4],
    },
    /// A push button.
    Button {
        /// The button's label.
        text: String,
        /// Action name reported on activation; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// A labelled on/off switch.
    Toggle {
        /// The toggle's label.
        text: String,
        /// Whether it is on.
        checked: bool,
        /// Action name reported on a change; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// A draggable value within a range.
    Slider {
        /// Current value, within `min..=max`.
        value: f32,
        /// Lowest value.
        min: f32,
        /// Highest value.
        max: f32,
        /// Increment; positive and no larger than the range.
        step: f32,
        /// Action name reported on a change; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// A read-only progress bar.
    Progress {
        /// Current value, within `min..=max`.
        value: f32,
        /// Value shown as empty.
        min: f32,
        /// Value shown as full.
        max: f32,
    },
    /// Editable text. `caret` and `anchor` are character indices; the selection
    /// is the range between them.
    TextInput {
        /// The edited value.
        #[serde(default)]
        text: String,
        /// Text shown while the value is empty.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        placeholder: String,
        /// Maximum length in characters.
        #[serde(default = "default_max_length")]
        max_length: u32,
        /// Hide the typed characters.
        #[serde(default, skip_serializing_if = "is_false")]
        password: bool,
        /// Allow newlines.
        #[serde(default, skip_serializing_if = "is_false")]
        multiline: bool,
        /// Caret position, in characters.
        #[serde(default, skip_serializing_if = "is_zero")]
        caret: u32,
        /// Other end of the selection, in characters.
        #[serde(default, skip_serializing_if = "is_zero")]
        anchor: u32,
        /// Action name reported on edits; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// Single choice; the option list opens as a popup above all UI.
    Dropdown {
        /// Option labels.
        options: Vec<String>,
        /// Index of the chosen option.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<u32>,
        /// Text shown while nothing is chosen.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        placeholder: String,
        /// Options shown before the popup scrolls.
        #[serde(default = "default_max_visible")]
        max_visible: u32,
        /// Action name reported on a choice; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// Scrolls its children; `offset` is clamped to the content extent.
    ScrollView {
        /// Scroll offset.
        #[serde(default)]
        offset: [f32; 2],
        /// Axes that scroll.
        #[serde(default)]
        axes: UiScrollAxes,
        /// Whether scrollbars are drawn.
        #[serde(default = "yes")]
        scrollbars: bool,
        /// Action name reported on scrolling; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// Selectable list whose children are the items (in vector order).
    List {
        /// Index of the selected item.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<u32>,
        /// Action name reported on selection; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// Fixed-extent items generated from one template child; only the visible
    /// range (plus overscan) is laid out and drawn.
    VirtualList {
        /// Number of items.
        item_count: u32,
        /// Size of one item along the list axis.
        item_extent: f32,
        /// ID of the only direct child, replicated per visible item.
        template: String,
        /// Scroll offset along the list axis, clamped to the content extent.
        #[serde(default)]
        scroll: f32,
        /// Index of the selected item.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        selected: Option<u32>,
        /// Extra items emitted on each side of the visible range.
        #[serde(default = "default_overscan")]
        overscan: u32,
        /// Lay the items out horizontally.
        #[serde(default, skip_serializing_if = "is_false")]
        horizontal: bool,
        /// Action name reported on selection or scrolling; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// Tab strip; child `n` (in vector order) is the panel for `labels[n]`.
    Tabs {
        /// Tab labels.
        labels: Vec<String>,
        /// Index of the open tab.
        #[serde(default)]
        selected: u32,
        /// Height of the tab strip.
        #[serde(default = "default_bar_height")]
        header_height: f32,
        /// Action name reported on a tab change; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
    /// Modal dialog: while open it is laid out centred over the viewport, blocks
    /// input to everything beneath and traps focus. Children are its content.
    ModalDialog {
        /// Dialog title.
        #[serde(default)]
        title: String,
        /// Whether the dialog is shown.
        #[serde(default)]
        open: bool,
        /// Button labels.
        #[serde(default)]
        buttons: Vec<String>,
        /// Height of the title bar.
        #[serde(default = "default_bar_height")]
        title_height: f32,
        /// Height of the button bar.
        #[serde(default = "default_bar_height")]
        button_height: f32,
        /// Action name reported on a button press; empty for none.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        action: String,
    },
}

/// Hover tooltip shown after `delay` seconds.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiTooltip {
    /// Tooltip text.
    pub text: String,
    /// Hover time before it shows, in seconds (0 to 10).
    #[serde(default = "default_tooltip_delay")]
    pub delay: f32,
}

/// Keyboard/gamepad navigation overrides. Direction targets are node IDs in
/// the same root; they win over spatial search when focusable.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct UiNavigation {
    /// Node focused on moving up.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub up: Option<String>,
    /// Node focused on moving down.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub down: Option<String>,
    /// Node focused on moving left.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub left: Option<String>,
    /// Node focused on moving right.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right: Option<String>,
    /// Tab order key: ascending, ties broken by paint order.
    #[serde(skip_serializing_if = "is_zero_i32")]
    pub tab_index: i32,
    /// `false` keeps a widget pointer-only (skipped by keyboard focus).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focusable: Option<bool>,
}

fn is_zero_i32(value: &i32) -> bool {
    *value == 0
}

impl UiWidget {
    /// Receives pointer presses.
    pub fn interactive(&self) -> bool {
        match self {
            // A rich label is a pointer target only when its markup has links.
            Self::RichLabel { markup } => markup.contains("[link="),
            _ => !matches!(
                self,
                Self::Container
                    | Self::Label { .. }
                    | Self::Image { .. }
                    | Self::NineSlice { .. }
                    | Self::Progress { .. }
            ),
        }
    }
    /// Can hold keyboard focus by default.
    pub fn focusable(&self) -> bool {
        self.interactive() && !matches!(self, Self::ScrollView { .. })
    }
    /// The action name of the widget; empty when it has none.
    pub fn action(&self) -> &str {
        match self {
            Self::Button { action, .. }
            | Self::Toggle { action, .. }
            | Self::Slider { action, .. }
            | Self::TextInput { action, .. }
            | Self::Dropdown { action, .. }
            | Self::ScrollView { action, .. }
            | Self::List { action, .. }
            | Self::VirtualList { action, .. }
            | Self::Tabs { action, .. }
            | Self::ModalDialog { action, .. } => action,
            _ => "",
        }
    }
    /// Every authored string, for the per-root text budget.
    #[doc(hidden)]
    pub fn strings(&self) -> Vec<&str> {
        match self {
            Self::Container | Self::Progress { .. } | Self::Slider { .. } => vec![],
            Self::Label { text } | Self::Button { text, .. } | Self::Toggle { text, .. } => {
                vec![text]
            }
            Self::RichLabel { markup } => vec![markup],
            Self::Image { texture, .. } | Self::NineSlice { texture, .. } => vec![texture],
            Self::TextInput {
                text, placeholder, ..
            } => vec![text, placeholder],
            Self::Dropdown {
                options,
                placeholder,
                ..
            } => options
                .iter()
                .map(String::as_str)
                .chain([placeholder.as_str()])
                .collect(),
            Self::ScrollView { .. } | Self::List { .. } => vec![],
            Self::VirtualList { template, .. } => vec![template],
            Self::Tabs { labels, .. } => labels.iter().map(String::as_str).collect(),
            Self::ModalDialog { title, buttons, .. } => buttons
                .iter()
                .map(String::as_str)
                .chain([title.as_str()])
                .collect(),
        }
    }
    /// Total byte length of [`UiWidget::strings`].
    #[doc(hidden)]
    pub fn text_bytes(&self) -> usize {
        self.strings().iter().map(|s| s.len()).sum()
    }

    /// Shape and range checks that need no hierarchy.
    pub(super) fn validate(&self, id: &str) -> Result<()> {
        let fail = |what: &str| Err(invalid(format!("{what} on UI node {id}")));
        if self.strings().iter().any(|s| s.len() > MAX_UI_TEXT)
            || self.action().len() > MAX_UI_ACTION
        {
            return fail("Text or action too long");
        }
        self.validate_display(id)?;
        self.validate_input(id)?;
        self.validate_container(id)
    }

    /// Value, image and nine-slice widgets.
    fn validate_display(&self, id: &str) -> Result<()> {
        let fail = |what: &str| Err(invalid(format!("{what} on UI node {id}")));
        let color = |c: &[f32; 4]| c.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v));
        match self {
            Self::Slider {
                value,
                min,
                max,
                step,
                ..
            } => {
                if !step.is_finite() || *step <= 0.0 || *step > max - min {
                    return Err(invalid("Slider step must be positive and within its range"));
                }
                validate_range(*value, *min, *max)?;
            }
            Self::Progress { value, min, max } => validate_range(*value, *min, *max)?,
            Self::Image {
                texture, uv, tint, ..
            } => {
                if texture.is_empty()
                    || texture.len() > 128
                    || !color(tint)
                    || !uv.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v))
                    || uv[0] + uv[2] > 1.0 + 1e-6
                    || uv[1] + uv[3] > 1.0 + 1e-6
                    || uv[2] <= 0.0
                    || uv[3] <= 0.0
                {
                    return fail("Image texture, UV rectangle or tint invalid");
                }
            }
            Self::NineSlice {
                texture,
                slices,
                border,
                tint,
                ..
            } => {
                let px = |v: &f32| v.is_finite() && (0.0..=MAX_UI_EXTENT).contains(v);
                if texture.is_empty()
                    || texture.len() > 128
                    || !color(tint)
                    || !slices.iter().all(px)
                    || !border.iter().flatten().all(px)
                {
                    return fail("Nine-slice texture, slices, border or tint invalid");
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Text input and dropdown.
    fn validate_input(&self, id: &str) -> Result<()> {
        let fail = |what: &str| Err(invalid(format!("{what} on UI node {id}")));
        let label = |s: &String| s.len() <= MAX_UI_LABEL;
        match self {
            Self::TextInput {
                text: value,
                placeholder,
                max_length,
                caret,
                anchor,
                multiline,
                ..
            } => {
                let chars = value.chars().count() as u32;
                if !(1..=MAX_UI_TEXT as u32).contains(max_length)
                    || placeholder.len() > MAX_UI_LABEL
                    || chars > *max_length
                    || *caret > chars
                    || *anchor > chars
                    || (!multiline && value.contains('\n'))
                    || value
                        .chars()
                        .any(|c| c.is_control() && c != '\n' && c != '\t')
                {
                    return fail("Text input value, length limit or caret invalid");
                }
            }
            Self::Dropdown {
                options,
                selected,
                max_visible,
                placeholder,
                ..
            } => {
                if options.len() > MAX_DROPDOWN_OPTIONS
                    || !options.iter().all(label)
                    || !label(placeholder)
                    || selected.is_some_and(|s| s as usize >= options.len())
                    || !(1..=MAX_DROPDOWN_OPTIONS as u32).contains(max_visible)
                {
                    return fail("Dropdown options, selection or popup size invalid");
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Scrolling, list, tab, dialog and rich-text widgets.
    fn validate_container(&self, id: &str) -> Result<()> {
        let fail = |what: &str| Err(invalid(format!("{what} on UI node {id}")));
        let label = |s: &String| s.len() <= MAX_UI_LABEL;
        match self {
            Self::ScrollView { offset, .. } => {
                if !offset
                    .iter()
                    .all(|v| v.is_finite() && (0.0..=MAX_SCROLL_OFFSET).contains(v))
                {
                    return fail("Scroll offset invalid");
                }
            }
            Self::VirtualList {
                item_count,
                item_extent,
                template,
                scroll: offset,
                selected,
                overscan,
                ..
            } => {
                if *item_count > MAX_VIRTUAL_ITEMS
                    || !item_extent.is_finite()
                    || !(1.0..=4096.0).contains(item_extent)
                    || template.is_empty()
                    || template.len() > 128
                    || !offset.is_finite()
                    || !(0.0..=MAX_SCROLL_OFFSET).contains(offset)
                    || selected.is_some_and(|s| s >= *item_count)
                    || *overscan > 16
                {
                    return fail(
                        "Virtual list count, extent, template, offset or selection invalid",
                    );
                }
            }
            Self::Tabs {
                labels,
                selected,
                header_height,
                ..
            } => {
                if labels.is_empty()
                    || labels.len() > MAX_TABS
                    || !labels.iter().all(label)
                    || *selected as usize >= labels.len()
                    || !header_height.is_finite()
                    || !(0.0..=256.0).contains(header_height)
                {
                    return fail("Tabs labels, selection or header height invalid");
                }
            }
            Self::ModalDialog {
                title,
                buttons,
                title_height,
                button_height,
                ..
            } if !label(title)
                || buttons.len() > MAX_DIALOG_BUTTONS
                || !buttons.iter().all(label)
                || ![title_height, button_height]
                    .iter()
                    .all(|v| v.is_finite() && (0.0..=256.0).contains(*v)) =>
            {
                return fail("Dialog title, buttons or bar heights invalid");
            }
            // The text engine rejects a malformed known tag; catching it here
            // keeps it out of the frame. (Run-time text goes through
            // `fit_markup` instead.)
            Self::RichLabel { markup } => {
                if let Err(e) = validate_markup(markup) {
                    return fail(&format!("RichLabel markup invalid ({e})"));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn validate_range(value: f32, min: f32, max: f32) -> Result<()> {
    if ![value, min, max, max - min].iter().all(|v| v.is_finite())
        || min >= max
        || value < min
        || value > max
    {
        return Err(invalid(
            "Widget range must be finite, increasing and contain its value",
        ));
    }
    Ok(())
}

impl UiTooltip {
    pub(super) fn validate(&self, id: &str) -> Result<()> {
        if self.text.len() > 1024 || !self.delay.is_finite() || !(0.0..=10.0).contains(&self.delay)
        {
            return Err(invalid(format!("Invalid tooltip on UI node {id}")));
        }
        Ok(())
    }
}

/// Visible item range `[start, end)` of a virtual list scrolled by `offset`
/// with a `viewport` main-axis extent, widened by `overscan` items each side
/// and capped at [`MAX_VIRTUAL_VISIBLE`] items.
pub fn virtual_range(
    item_count: u32,
    item_extent: f32,
    offset: f32,
    viewport: f32,
    overscan: u32,
) -> std::ops::Range<u32> {
    if item_count == 0
        || !item_extent.is_finite()
        || item_extent <= 0.0
        || !viewport.is_finite()
        || viewport <= 0.0
    {
        return 0..0;
    }
    let max = (item_count as f32 * item_extent - viewport).max(0.0);
    let offset = if offset.is_finite() {
        offset.clamp(0.0, max)
    } else {
        0.0
    };
    let first = (offset / item_extent).floor() as u32;
    let last = ((offset + viewport) / item_extent).ceil() as u32;
    let start = first.saturating_sub(overscan).min(item_count);
    let end = last.saturating_add(overscan).min(item_count);
    start..end.min(start.saturating_add(MAX_VIRTUAL_VISIBLE))
}

impl UiWidget {
    /// The serialized `kind` of this widget.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::Container => "container",
            Self::Label { .. } => "label",
            Self::RichLabel { .. } => "rich_label",
            Self::Image { .. } => "image",
            Self::NineSlice { .. } => "nine_slice",
            Self::Button { .. } => "button",
            Self::Toggle { .. } => "toggle",
            Self::Slider { .. } => "slider",
            Self::Progress { .. } => "progress",
            Self::TextInput { .. } => "text_input",
            Self::Dropdown { .. } => "dropdown",
            Self::ScrollView { .. } => "scroll_view",
            Self::List { .. } => "list",
            Self::VirtualList { .. } => "virtual_list",
            Self::Tabs { .. } => "tabs",
            Self::ModalDialog { .. } => "modal_dialog",
        }
    }
}
