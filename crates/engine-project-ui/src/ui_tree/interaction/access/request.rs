//! Applies one assistive-technology request to the node it names.
use super::*;

impl GameUi {
    pub(super) fn apply_request(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        request: &UiAccessRequest,
        events: &mut Vec<UiWidgetEvent>,
    ) -> UiAccessStatus {
        let id = &request.target;
        if request.action == UiAccessAction::ScrollIntoView {
            return if self.scroll_into_view(roots, frame, &id.root, &id.node, id.item, events) {
                UiAccessStatus::Applied
            } else {
                UiAccessStatus::NotFound
            };
        }
        let key = UiInteraction {
            root: id.root.clone(),
            node: id.node.clone(),
        };
        let target_index = frame.find(&key).filter(|_| id.item.is_none());
        let Some(t) = target_index else {
            return self.apply_indirect(roots, frame, request, events);
        };
        if !frame.allowed(t) {
            return UiAccessStatus::Blocked;
        }
        let target = &frame.targets[t];
        if let UiAccessAction::SetTextSelection { anchor, caret } = &request.action {
            if id.part.is_some() || !target.focusable {
                return UiAccessStatus::Unsupported;
            }
            return self.select_text(roots, target, *anchor, *caret);
        }
        let widget = node(roots, target).widget.clone();
        if target.focusable
            && !matches!(
                request.action,
                UiAccessAction::Expand | UiAccessAction::Collapse
            )
        {
            // Pointer presses focus a focusable widget; so do these.
            self.focus = Some(target.key.clone());
        }
        match (&request.action, id.part) {
            (UiAccessAction::Focus, _) => {
                if target.focusable {
                    UiAccessStatus::Applied
                } else {
                    UiAccessStatus::Unsupported
                }
            }
            (UiAccessAction::Click, part) => {
                self.apply_click(roots, target, part, widget, frame.viewport, events)
            }
            (UiAccessAction::Increment | UiAccessAction::Decrement, None) => {
                let direction = if request.action == UiAccessAction::Increment {
                    1
                } else {
                    -1
                };
                match widget {
                    UiWidget::Slider { .. } => {
                        events.extend(activate(roots, target, None, direction));
                        UiAccessStatus::Applied
                    }
                    _ => UiAccessStatus::Unsupported,
                }
            }
            (UiAccessAction::SetNumeric(value), None) => match widget {
                UiWidget::Slider { .. } => set_numeric(roots, target, *value, events),
                _ => UiAccessStatus::Unsupported,
            },
            (UiAccessAction::SetText(text), None) => {
                self.cancel_preedit_for(target);
                set_text(roots, target, text, events)
            }
            (UiAccessAction::Expand, None) => match widget {
                UiWidget::Dropdown {
                    selected, options, ..
                } => {
                    self.show_popup(target, selected, options.len());
                    UiAccessStatus::Applied
                }
                _ => UiAccessStatus::Unsupported,
            },
            (UiAccessAction::Collapse, None) => match widget {
                UiWidget::Dropdown { .. } => {
                    if self.popup.as_ref().is_some_and(|p| p.key == target.key) {
                        self.popup = None;
                    }
                    UiAccessStatus::Applied
                }
                _ => UiAccessStatus::Unsupported,
            },
            _ => UiAccessStatus::Unsupported,
        }
    }

    fn select_text(
        &mut self,
        roots: &mut [(String, UiRoot)],
        target: &Target,
        start: u32,
        end: u32,
    ) -> UiAccessStatus {
        let UiWidget::TextInput {
            text,
            password: false,
            anchor,
            caret,
            ..
        } = &mut node_mut(roots, target).widget
        else {
            return UiAccessStatus::Unsupported;
        };
        // Another queued edit may have shortened the value since the tree was sent.
        if start.max(end) as usize > text.chars().count() {
            return UiAccessStatus::Rejected;
        }
        *anchor = start;
        *caret = end;
        self.focus = Some(target.key.clone());
        self.cancel_preedit_for(target);
        UiAccessStatus::Applied
    }

    fn cancel_preedit_for(&mut self, target: &Target) {
        if self.preedit.as_ref().is_some_and(|(k, _)| *k == target.key) {
            self.preedit = None;
        }
    }

    /// A click on an input target: on the widget itself (no `part`) or on one
    /// of its tabs, dialog buttons or dropdown options.
    fn apply_click(
        &mut self,
        roots: &mut [(String, UiRoot)],
        target: &Target,
        part: Option<AccessPart>,
        widget: UiWidget,
        viewport: [u32; 2],
        events: &mut Vec<UiWidgetEvent>,
    ) -> UiAccessStatus {
        match part {
            None => match widget {
                UiWidget::Button { .. } | UiWidget::Toggle { .. } => {
                    events.extend(activate(roots, target, None, 0));
                    UiAccessStatus::Applied
                }
                UiWidget::Dropdown {
                    selected, options, ..
                } => {
                    self.show_popup(target, selected, options.len());
                    UiAccessStatus::Applied
                }
                UiWidget::TextInput { .. } => UiAccessStatus::Applied,
                UiWidget::RichLabel { .. } => {
                    let ctx = UiTickContext {
                        viewport,
                        dt: 0.0,
                        text: &NullTextBackend,
                    };
                    match link_regions(roots, target, &ctx).into_iter().next() {
                        Some(link) => {
                            events.push(link_event(roots, target, &link.id));
                            UiAccessStatus::Applied
                        }
                        None => UiAccessStatus::Unsupported,
                    }
                }
                _ => UiAccessStatus::Unsupported,
            },
            Some(AccessPart::Tab(i)) => match widget {
                UiWidget::Tabs { labels, .. } if (i as usize) < labels.len() => {
                    events.extend(select(roots, target, i, None));
                    UiAccessStatus::Applied
                }
                _ => UiAccessStatus::NotFound,
            },
            Some(AccessPart::Button(i)) => match widget {
                UiWidget::ModalDialog { buttons, .. } if (i as usize) < buttons.len() => {
                    events.extend(close_dialog(roots, target, i64::from(i)));
                    UiAccessStatus::Applied
                }
                _ => UiAccessStatus::NotFound,
            },
            Some(AccessPart::Option(i)) => match widget {
                UiWidget::Dropdown { options, .. } if (i as usize) < options.len() => {
                    self.choose_option(roots, target, i, events);
                    UiAccessStatus::Applied
                }
                _ => UiAccessStatus::NotFound,
            },
            _ => UiAccessStatus::Unsupported,
        }
    }

    /// Requests for nodes that are not input targets: list items (click
    /// selects), and nodes that are disabled or missing.
    fn apply_indirect(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        request: &UiAccessRequest,
        events: &mut Vec<UiWidgetEvent>,
    ) -> UiAccessStatus {
        let id = &request.target;
        let Some((f, n)) = locate(roots, frame, &id.root, &id.node) else {
            return UiAccessStatus::NotFound;
        };
        let laid = &frame.roots[f].laid;
        let Some(bounds) = laid.boxes.iter().find(|b| b.node == n && b.item == id.item) else {
            return UiAccessStatus::NotFound;
        };
        let disabled = !bounds.enabled;
        let nodes = &roots[frame.roots[f].root].1.tree.nodes;
        let index = match laid.hierarchy.parents[n] {
            Some(p) => match &nodes[p].widget {
                UiWidget::List { .. } => laid.hierarchy.children[p].iter().position(|c| *c == n),
                UiWidget::VirtualList { .. } if laid.hierarchy.children[p].first() == Some(&n) => {
                    id.item.map(|i| i as usize)
                }
                _ => None,
            }
            .map(|i| (p, i)),
            None => None,
        };
        let supported = matches!(
            request.action,
            UiAccessAction::Click | UiAccessAction::Focus
        );
        match index {
            Some((p, i)) if supported && !disabled => {
                let owner = UiInteraction {
                    root: id.root.clone(),
                    node: nodes[p].id.clone(),
                };
                let Some(t) = frame.find(&owner) else {
                    return UiAccessStatus::Blocked;
                };
                if !frame.allowed(t) {
                    return UiAccessStatus::Blocked;
                }
                let target = &frame.targets[t];
                if target.focusable {
                    self.focus = Some(owner);
                }
                if request.action == UiAccessAction::Click {
                    events.extend(select(roots, target, i as u32, None));
                }
                UiAccessStatus::Applied
            }
            _ if disabled => UiAccessStatus::Blocked,
            _ => UiAccessStatus::Unsupported,
        }
    }

    fn show_popup(&mut self, target: &Target, selected: Option<u32>, options: usize) {
        if options > 0 {
            let highlight = selected.unwrap_or(0);
            self.popup = Some(PopupState {
                key: target.key.clone(),
                highlight,
                first: highlight,
            });
        }
    }

    fn choose_option(
        &mut self,
        roots: &mut [(String, UiRoot)],
        target: &Target,
        index: u32,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        let node = node_mut(roots, target);
        if let UiWidget::Dropdown { selected, .. } = &mut node.widget
            && *selected != Some(index)
        {
            *selected = Some(index);
            let node = &*node;
            events.push(event(target, node, "ui.selection_changed", json!(index)));
        }
        if self.popup.as_ref().is_some_and(|p| p.key == target.key) {
            self.popup = None;
        }
    }
}

fn set_numeric(
    roots: &mut [(String, UiRoot)],
    target: &Target,
    requested: f64,
    events: &mut Vec<UiWidgetEvent>,
) -> UiAccessStatus {
    let node = node_mut(roots, target);
    let UiWidget::Slider {
        value,
        min,
        max,
        step,
        ..
    } = &mut node.widget
    else {
        return UiAccessStatus::Unsupported;
    };
    if !requested.is_finite() || requested < f64::from(*min) || requested > f64::from(*max) {
        return UiAccessStatus::Rejected;
    }
    let previous = *value;
    *value = quantize(requested as f32, *min, *max, *step);
    if *value != previous {
        let current = *value;
        let node = &*node;
        events.push(event(target, node, "ui.value_changed", json!(current)));
    }
    UiAccessStatus::Applied
}

fn set_text(
    roots: &mut [(String, UiRoot)],
    target: &Target,
    text: &str,
    events: &mut Vec<UiWidgetEvent>,
) -> UiAccessStatus {
    let spare = MAX_UI_ROOT_TEXT.saturating_sub(roots[target.root].1.tree.text_bytes());
    let node = node_mut(roots, target);
    let UiWidget::TextInput {
        text: value,
        caret,
        anchor,
        max_length,
        multiline,
        ..
    } = &mut node.widget
    else {
        return UiAccessStatus::Unsupported;
    };
    let chars = text.chars().count() as u32;
    // `maxLength` counts characters; the value is also bounded in bytes by the
    // string limit and by what is left of the root's text budget.
    if chars > *max_length
        || text.len() > MAX_UI_TEXT
        || text.len() > value.len() + spare
        || (!*multiline && text.contains('\n'))
        || text
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return UiAccessStatus::Rejected;
    }
    let changed = value != text;
    *value = text.to_owned();
    *caret = chars;
    *anchor = chars;
    if changed {
        let node = &*node;
        events.push(event(target, node, "ui.text_changed", json!(text)));
    }
    UiAccessStatus::Applied
}
