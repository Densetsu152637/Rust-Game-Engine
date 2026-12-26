//! Role, name, value, states and actions of each widget kind.
use super::{
    AccessAction, AccessNode, AccessRole, AccessValue,
    build::{Builder, FrameView},
};
use crate::ui_tree::{UiNode, UiWidget, text};

impl Builder<'_> {
    /// Role, name, value and states from the widget kind.
    pub(super) fn describe(&self, view: &FrameView<'_>, node: &UiNode, out: &mut AccessNode) {
        let tip_name = |text: &str| (!text.is_empty()).then(|| text.to_owned());
        match &node.widget {
            UiWidget::Container => out.role = AccessRole::Group,
            UiWidget::Label { text } => {
                out.role = AccessRole::Label;
                out.name = tip_name(text);
            }
            UiWidget::RichLabel { markup } => {
                out.role = AccessRole::Label;
                out.name = tip_name(&text::plain_markup_text(markup));
            }
            UiWidget::Image { .. } | UiWidget::NineSlice { .. } => out.role = AccessRole::Image,
            UiWidget::Button { text, .. } => {
                out.role = AccessRole::Button;
                out.name = tip_name(text);
            }
            UiWidget::Toggle { text, checked, .. } => {
                out.role = AccessRole::CheckBox;
                out.name = tip_name(text);
                out.states.checked = Some(*checked);
            }
            UiWidget::Slider {
                value,
                min,
                max,
                step,
                ..
            } => {
                out.role = AccessRole::Slider;
                out.value = Some(AccessValue::Number {
                    value: f64::from(*value),
                    min: f64::from(*min),
                    max: f64::from(*max),
                    step: f64::from(*step),
                });
            }
            UiWidget::Progress { value, min, max } => {
                out.role = AccessRole::ProgressBar;
                out.value = Some(AccessValue::Number {
                    value: f64::from(*value),
                    min: f64::from(*min),
                    max: f64::from(*max),
                    step: 0.0,
                });
            }
            UiWidget::TextInput {
                text,
                placeholder,
                password,
                multiline,
                anchor,
                caret,
                ..
            } => {
                out.role = if *password {
                    AccessRole::PasswordInput
                } else if *multiline {
                    AccessRole::MultilineTextInput
                } else {
                    AccessRole::TextInput
                };
                out.states.password = *password;
                // A password is never exposed.
                if !password {
                    out.value = Some(AccessValue::Text(text.clone()));
                    out.text_selection = Some((*anchor, *caret));
                }
                out.placeholder = tip_name(placeholder);
            }
            UiWidget::Dropdown {
                options,
                selected,
                placeholder,
                ..
            } => {
                out.role = AccessRole::ComboBox;
                let current = selected.and_then(|s| options.get(s as usize));
                out.value = current.map(|c| AccessValue::Text(c.clone()));
                out.placeholder = tip_name(placeholder);
                let open = self
                    .input
                    .popup
                    .as_ref()
                    .is_some_and(|(k, _)| k.node == node.id && k.root == view.id);
                out.states.expanded = Some(open);
            }
            UiWidget::ScrollView { .. } => out.role = AccessRole::ScrollView,
            UiWidget::List { .. } | UiWidget::VirtualList { .. } => out.role = AccessRole::List,
            UiWidget::Tabs { .. } => out.role = AccessRole::TabList,
            UiWidget::ModalDialog { title, .. } => {
                out.role = AccessRole::Dialog;
                out.name = tip_name(title);
                out.states.modal = true;
            }
        }
        if let Some(role) = node.accessibility.as_ref().and_then(|a| a.role) {
            out.role = role;
        }
    }

    pub(super) fn widget_actions(&self, widget: &UiWidget, out: &mut AccessNode) {
        use AccessAction::*;
        match widget {
            UiWidget::Button { .. } | UiWidget::Toggle { .. } => {
                out.actions.insert(Click);
            }
            UiWidget::Slider { .. } => out.actions.extend([Increment, Decrement, SetValue]),
            UiWidget::TextInput { .. } => {
                out.actions.extend([SetValue, Click]);
                if out.text_selection.is_some() {
                    out.actions.insert(SetTextSelection);
                }
            }
            UiWidget::Dropdown { .. } => {
                out.actions.insert(Click);
                out.actions.insert(if out.states.expanded == Some(true) {
                    Collapse
                } else {
                    Expand
                });
            }
            UiWidget::RichLabel { .. } if widget.interactive() => {
                out.actions.insert(Click);
            }
            _ => {}
        }
    }
}
