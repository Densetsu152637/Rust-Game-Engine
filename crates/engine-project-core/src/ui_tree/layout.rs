//! Layout on taffy (flexbox, CSS grid, absolute positioning). Legacy modes map
//! onto taffy so version-1 trees keep their rectangles: `absolute` becomes a
//! one-cell overlay grid, `row`/`column` become flex lines with `fill` as
//! `flex: 1 1 0` (zero minimum) and non-shrinking pixel/percent items.
use super::{tree::Hierarchy, *};
use emit::Emitter;
use measure::measure;
use taffy as tf;
use taffy_style::{overlay_container, taffy_style};

mod emit;
mod measure;
mod taffy_style;

pub(super) use measure::mask;
#[doc(hidden)]
pub use measure::{display_text, text_request};

/// Boxes per root per layout, counting virtual-list replicas.
pub const MAX_UI_BOXES: usize = 16384;
/// Space before toggle text for the check box.
pub(super) const TOGGLE_INDENT: f32 = 16.0;
/// Space after dropdown text for the arrow.
pub(super) const DROPDOWN_ARROW: f32 = 16.0;
/// Scrollbar thickness; reserved as end padding on scroll views with bars.
pub(super) const SCROLLBAR: f32 = 8.0;
/// Password inputs render every character as this mask.
pub(super) const PASSWORD_MASK: char = '*';

/// A visible node's logical-pixel rectangle and ancestor clip, in paint order.
#[derive(Clone, Debug, PartialEq)]
pub struct UiBox {
    /// Index of the node.
    pub node: usize,
    /// Border box after layout, scroll and `offset` translation.
    pub rect: Rect,
    /// `rect` minus resolved padding (including widget chrome such as tab
    /// headers, dialog bars and scrollbar gutters).
    pub content: Rect,
    /// Intersection of ancestor clips; `rect` itself is not included.
    pub clip: Rect,
    /// Whether the node takes input.
    pub enabled: bool,
    /// Virtual-list item index when this box is a template replica.
    pub item: Option<u32>,
    /// Part of an open modal dialog laid out above the base tree.
    pub overlay: bool,
    /// Applied (clamped) scroll offset of a scroll view or virtual list.
    pub scroll: [f32; 2],
    /// Largest valid scroll offset per axis (0 when not scrollable).
    pub scroll_max: [f32; 2],
}

impl UiBox {
    /// Whether `point` hits the box within its clip.
    pub fn hit(&self, point: [f32; 2]) -> bool {
        self.enabled && contains(self.rect, point) && contains(self.clip, point)
    }
    /// The area children are clipped to (also the visible hit area).
    pub fn visible(&self) -> Rect {
        intersection(self.rect, self.clip)
    }
}

/// A finished layout.
#[doc(hidden)]
pub struct Laid {
    /// The boxes.
    pub boxes: Vec<UiBox>,
    /// The tree hierarchy.
    pub hierarchy: Hierarchy,
}

#[derive(Clone, Copy, PartialEq)]
enum Parent {
    Overlay,
    Flex { row: bool },
    Grid,
    Template { horizontal: bool, extent: f32 },
}

impl UiTree {
    /// Layout without fonts: text measures as empty. Rectangles of nodes with
    /// explicit sizes are identical to [`UiTree::layout_with`].
    ///
    /// # Errors
    /// The errors of [`UiTree::layout_with`].
    pub fn layout(&self, viewport: [u32; 2]) -> Result<Vec<UiBox>> {
        self.layout_with(viewport, &NullTextBackend)
    }

    /// Layout measuring content-sized text through `text`.
    ///
    /// # Errors
    /// Returns `ui.tree.invalid` for an invalid viewport or tree, `ui.layout.failed` when the
    /// layout engine fails, and the text backend's errors.
    pub fn layout_with(&self, viewport: [u32; 2], text: &dyn UiTextBackend) -> Result<Vec<UiBox>> {
        Ok(self.laid(viewport, text)?.boxes)
    }

    /// Lays the tree out in `viewport`.
    ///
    /// # Errors
    /// Returns `ui.tree.invalid` for an invalid viewport or tree, `ui.layout.failed` when the
    /// layout engine fails, and the text backend's errors.
    #[doc(hidden)]
    pub fn laid(&self, viewport: [u32; 2], text: &dyn UiTextBackend) -> Result<Laid> {
        if viewport.contains(&0) || viewport.iter().any(|v| *v > 16384) {
            return Err(invalid("Invalid UI viewport"));
        }
        let hierarchy = self.hierarchy()?;
        let mut taffy: tf::TaffyTree<usize> = tf::TaffyTree::with_capacity(self.nodes.len() + 4);
        taffy.disable_rounding();
        let mut ids = vec![None; self.nodes.len()];
        let mut builder = Builder {
            tree: self,
            hierarchy: &hierarchy,
            taffy: &mut taffy,
            ids: &mut ids,
        };
        let size = tf::Size {
            width: viewport[0] as f32,
            height: viewport[1] as f32,
        };
        let roots: Vec<usize> = hierarchy
            .roots
            .iter()
            .copied()
            .filter(|r| builder.included(*r))
            .collect();
        let base = builder.viewport(&roots, size, false)?;
        // Open dialogs leave the base flow and are laid out centred in their own root.
        let dialogs: Vec<usize> = (0..self.nodes.len())
            .filter(|i| {
                matches!(
                    self.nodes[*i].widget,
                    UiWidget::ModalDialog { open: true, .. }
                ) && self.nodes[*i].visible
                    && hierarchy.ancestors(*i).all(|a| self.nodes[a].visible)
            })
            .collect();
        let mut overlay_roots = vec![];
        for dialog in &dialogs {
            overlay_roots.push(builder.viewport(&[*dialog], size, true)?);
        }
        let space = tf::Size {
            width: tf::AvailableSpace::Definite(size.width),
            height: tf::AvailableSpace::Definite(size.height),
        };
        for root in std::iter::once(base).chain(overlay_roots) {
            taffy
                .compute_layout_with_measure(root, space, |inputs, _, context, style| {
                    tf::compute_leaf_layout(
                        inputs,
                        style,
                        |_, _| 0.0,
                        |known, available| match context {
                            Some(index) => measure(self, *index, text, known, available),
                            None => tf::Size::ZERO,
                        },
                    )
                })
                .map_err(|e| Error::new("ui.layout.failed", format!("{e:?}")))?;
        }
        let mut emitter = Emitter {
            tree: self,
            hierarchy: &hierarchy,
            taffy: &taffy,
            ids: &ids,
            boxes: Vec::with_capacity(self.nodes.len()),
        };
        let screen = viewport_rect(viewport);
        for root in roots {
            emitter.emit(root, [0.0; 2], screen, true, None, false)?;
        }
        for dialog in dialogs {
            let enabled = hierarchy.ancestors(dialog).all(|a| self.nodes[a].enabled);
            emitter.emit(dialog, [0.0; 2], screen, enabled, None, true)?;
        }
        let boxes = emitter.boxes;
        Ok(Laid { boxes, hierarchy })
    }
}

struct Builder<'a> {
    tree: &'a UiTree,
    hierarchy: &'a Hierarchy,
    taffy: &'a mut tf::TaffyTree<usize>,
    ids: &'a mut Vec<Option<tf::NodeId>>,
}

fn layout_error(e: tf::TaffyError) -> Error {
    Error::new("ui.layout.failed", format!("{e:?}"))
}

impl Builder<'_> {
    /// Visible nodes that take part in the base flow (open or closed dialogs never do).
    fn included(&self, index: usize) -> bool {
        let node = &self.tree.nodes[index];
        node.visible && !matches!(node.widget, UiWidget::ModalDialog { .. })
    }

    fn children(&self, index: usize) -> Vec<usize> {
        let children = &self.hierarchy.children[index];
        match &self.tree.nodes[index].widget {
            UiWidget::Tabs { selected, .. } => children
                .get(*selected as usize)
                .copied()
                .filter(|c| self.included(*c))
                .into_iter()
                .collect(),
            _ => children
                .iter()
                .copied()
                .filter(|c| self.included(*c))
                .collect(),
        }
    }

    fn viewport(
        &mut self,
        roots: &[usize],
        size: tf::Size<f32>,
        centred: bool,
    ) -> Result<tf::NodeId> {
        let mut children = Vec::with_capacity(roots.len());
        for root in roots {
            children.push(self.build(*root, Parent::Overlay)?);
        }
        let mut style = overlay_container();
        style.size = tf::Size {
            width: tf::Dimension::length(size.width),
            height: tf::Dimension::length(size.height),
        };
        if centred {
            style.justify_items = tf::AlignItems::CENTER;
            style.align_items = tf::AlignItems::CENTER;
        }
        self.taffy
            .new_with_children(style, &children)
            .map_err(layout_error)
    }

    fn build(&mut self, index: usize, parent: Parent) -> Result<tf::NodeId> {
        let node = &self.tree.nodes[index];
        let mode = match &node.widget {
            UiWidget::VirtualList {
                horizontal,
                item_extent,
                ..
            } => Parent::Template {
                horizontal: *horizontal,
                extent: *item_extent,
            },
            _ => match node.style.layout {
                UiLayout::Absolute => Parent::Overlay,
                UiLayout::Grid => Parent::Grid,
                layout => Parent::Flex {
                    row: layout.is_row(),
                },
            },
        };
        let mut children = vec![];
        for child in self.children(index) {
            children.push(self.build(child, mode)?);
        }
        let style = taffy_style(node, parent);
        let id = if children.is_empty() {
            self.taffy.new_leaf_with_context(style, index)
        } else {
            self.taffy.new_with_children(style, &children)
        }
        .map_err(layout_error)?;
        self.ids[index] = Some(id);
        Ok(id)
    }
}
