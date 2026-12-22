//! Widget mutations and the events they report, shared by pointer, keyboard and
//! accessibility input.
use super::*;

pub(super) fn event(target: &Target, node: &UiNode, name: &str, value: Value) -> UiWidgetEvent {
    UiWidgetEvent {
        root: target.key.root.clone(),
        node: node.id.clone(),
        name: name.into(),
        action: node.widget.action().to_owned(),
        value,
    }
}

/// Select index `index` on a list, virtual list or tabs widget.
pub(super) fn select(
    roots: &mut [(String, UiRoot)],
    target: &Target,
    index: u32,
    reveal: Option<f32>,
) -> Option<UiWidgetEvent> {
    let node = node_mut(roots, target);
    let name = match &mut node.widget {
        UiWidget::List { selected, .. } => {
            let changed = *selected != Some(index);
            *selected = Some(index);
            changed.then_some("ui.selection_changed")
        }
        UiWidget::VirtualList {
            selected,
            scroll: offset,
            ..
        } => {
            if let Some(reveal) = reveal {
                *offset = reveal.max(0.0);
            }
            let changed = *selected != Some(index);
            *selected = Some(index);
            changed.then_some("ui.selection_changed")
        }
        UiWidget::Tabs { selected, .. } => {
            let changed = *selected != index;
            *selected = index;
            changed.then_some("ui.tab_changed")
        }
        _ => None,
    }?;
    Some(event(target, node, name, json!(index)))
}

pub(super) fn scroll_to(
    roots: &mut [(String, UiRoot)],
    target: &Target,
    to: [f32; 2],
) -> Option<UiWidgetEvent> {
    let max = target.bounds.scroll_max;
    let to = [to[0].clamp(0.0, max[0]), to[1].clamp(0.0, max[1])];
    let node = node_mut(roots, target);
    let value = match &mut node.widget {
        UiWidget::ScrollView { offset, .. } => {
            if *offset == to {
                return None;
            }
            *offset = to;
            json!(to)
        }
        UiWidget::VirtualList {
            scroll: offset,
            horizontal,
            ..
        } => {
            let along = if *horizontal { to[0] } else { to[1] };
            if *offset == along {
                return None;
            }
            *offset = along;
            json!(along)
        }
        _ => return None,
    };
    Some(event(target, node, "ui.scrolled", value))
}

/// Close a modal dialog with button `result` (-1 = cancelled).
pub(super) fn close_dialog(
    roots: &mut [(String, UiRoot)],
    target: &Target,
    result: i64,
) -> Option<UiWidgetEvent> {
    let node = node_mut(roots, target);
    let UiWidget::ModalDialog { open, .. } = &mut node.widget else {
        return None;
    };
    *open = false;
    Some(event(target, node, "ui.dialog_result", json!(result)))
}

pub(super) fn activate(
    roots: &mut [(String, UiRoot)],
    target: &Target,
    pointer: Option<[f32; 2]>,
    direction: i32,
) -> Option<UiWidgetEvent> {
    let node = node_mut(roots, target);
    let content = target.bounds.content;
    let (name, value) = match &mut node.widget {
        UiWidget::Button { .. } if direction == 0 => ("ui.clicked", Value::Null),
        UiWidget::Toggle { checked, .. } if direction == 0 => {
            *checked = !*checked;
            ("ui.value_changed", Value::Bool(*checked))
        }
        UiWidget::Slider {
            value,
            min,
            max,
            step,
            ..
        } => {
            let previous = *value;
            let candidate = if let Some(pointer) = pointer {
                if !pointer.iter().all(|v| v.is_finite()) || content.width <= 0.0 {
                    return None;
                }
                *min + ((pointer[0] - content.x) / content.width).clamp(0.0, 1.0) * (*max - *min)
            } else if direction != 0 {
                *value + direction as f32 * *step
            } else {
                return None;
            };
            *value = quantize(candidate, *min, *max, *step);
            if *value == previous {
                return None;
            }
            ("ui.value_changed", json!(*value))
        }
        _ => return None,
    };
    let node = &*node;
    Some(event(target, node, name, value))
}

/// `candidate` snapped to the slider step grid and clamped to its range.
pub(super) fn quantize(candidate: f32, min: f32, max: f32, step: f32) -> f32 {
    // Calculate in f64 so a tiny positive step cannot overflow quantization.
    let steps = ((candidate as f64 - min as f64) / step as f64).round();
    if candidate >= max {
        max
    } else if candidate <= min {
        min
    } else {
        (steps * step as f64 + min as f64).clamp(min as f64, max as f64) as f32
    }
}

/// Link regions of a rich label, relative to its content box. Empty for
/// backends without rich text (the bitmap backend) and for unlinked text.
pub(super) fn link_regions(
    roots: &[(String, UiRoot)],
    target: &Target,
    ctx: &UiTickContext<'_>,
) -> Vec<UiLinkRegion> {
    let node = node(roots, target);
    let Some((content, kind, _, _)) = layout::display_text(node) else {
        return vec![];
    };
    let request = layout::text_request(node, &content, kind, Some(target.bounds.content.width));
    ctx.text
        .layout(&request)
        .map(|l| l.links)
        .unwrap_or_default()
}

pub(super) fn link_event(roots: &[(String, UiRoot)], target: &Target, id: &str) -> UiWidgetEvent {
    event(target, node(roots, target), "ui.link_activated", json!(id))
}
