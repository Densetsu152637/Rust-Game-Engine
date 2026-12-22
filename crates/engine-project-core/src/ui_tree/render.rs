//! Baseline draw extraction through the native `runtime::Draw` path. Visual
//! styling beyond these defaults belongs to the styling layer.
#![deny(clippy::too_many_lines)]
use super::{text_edit::UiPreedit, *};
use crate::{
    content::{FontAtlas, Mesh, Texture},
    runtime::Draw,
};
use geometry::quad;
use painter::PaintTransform;
use std::{collections::BTreeMap, sync::Arc};

mod geometry;
mod node;
mod overlay;
mod painter;

/// Draw layer of open modal dialogs (and their backdrop).
pub const UI_DIALOG_LAYER: i32 = i32::MAX - 1;
/// Draw layer of dropdown popups and tooltips.
pub const UI_POPUP_LAYER: i32 = i32::MAX;

/// Interaction state one root needs for drawing (see `GameUi::render_state`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UiRenderState {
    /// Node with keyboard focus.
    pub focus: Option<String>,
    /// Node being pressed.
    pub pressed: Option<String>,
    /// Open dropdown: node, highlighted option, first visible option.
    pub popup: Option<(String, u32, u32)>,
    /// Active input-method composition.
    pub preedit: Option<(String, UiPreedit)>,
    /// Tooltip owner, text and anchor point.
    pub tooltip: Option<(String, String, [f32; 2])>,
    /// Active dialog and its highlighted button.
    pub dialog_choice: Option<(String, u32)>,
    /// The root is drawn from a theme; state looks come from its rules, so the
    /// built-in pressed darkening is skipped.
    pub themed: bool,
    /// Per-item text of virtual-list template nodes (`itemText` bindings).
    pub item_texts: UiItemTexts,
    /// Focus ring thickness in logical pixels; `0` draws the default 2.
    pub focus_thickness: f32,
    /// Draw the focus ring as a light ring inside a dark one.
    pub focus_contrast: bool,
}

impl UiRoot {
    /// Extract native render draws with only a focus highlight. Text requires a
    /// font asset; an empty font is valid only on widgets without text.
    /// Missing assets are explicit errors.
    ///
    /// # Errors
    /// The errors of [`UiRoot::extract_draws_with`].
    pub fn extract_draws(
        &self,
        id: &str,
        viewport: [u32; 2],
        focus: Option<&str>,
        fonts: &BTreeMap<String, FontAtlas>,
        textures: &BTreeMap<String, Arc<Texture>>,
    ) -> Result<Vec<Draw>> {
        let state = UiRenderState {
            focus: focus.map(str::to_owned),
            ..Default::default()
        };
        self.extract_draws_with(
            id,
            viewport,
            &state,
            &BitmapTextBackend::new(fonts, textures),
            textures,
        )
    }

    /// Extract draws using interaction `state`, laying text out with `text`.
    /// `textures` resolves image and nine-slice widgets.
    ///
    /// # Errors
    /// Returns the document validation, layout and painting errors.
    pub fn extract_draws_with(
        &self,
        id: &str,
        viewport: [u32; 2],
        state: &UiRenderState,
        text: &dyn UiTextBackend,
        textures: &BTreeMap<String, Arc<Texture>>,
    ) -> Result<Vec<Draw>> {
        self.validate()?;
        if !self.visible {
            return Ok(vec![]);
        }
        let laid = self.tree.laid(viewport, text)?;
        // Hex plus a low-sorting terminator preserves root lexical order even
        // for IDs that are prefixes of one another or contain punctuation.
        let root_key: String = id.bytes().map(|byte| format!("{byte:02x}")).collect();
        let layer_key = (self.layer as i64 - i32::MIN as i64) as u32;
        let mut painter = Painter {
            root: self,
            laid: &laid,
            state,
            text,
            textures,
            viewport,
            draws: vec![],
            latest: vec![None; self.tree.nodes.len()],
            xf: PaintTransform::IDENTITY,
        };
        let mut backdrop = false;
        for (order, bounds) in laid.boxes.iter().enumerate() {
            let (prefix, layer) = if bounds.overlay {
                (
                    format!("game-ui:~{layer_key:08x}{root_key}!"),
                    UI_DIALOG_LAYER,
                )
            } else {
                (format!("game-ui:{root_key}!"), self.layer)
            };
            if bounds.overlay && !backdrop {
                backdrop = true;
                let mut mesh = Mesh::default();
                quad(&mut mesh, viewport_rect(viewport), [0.0, 0.0, 0.0, 0.5]);
                painter.push(
                    format!("{prefix}00000:"),
                    mesh,
                    None,
                    layer,
                    viewport_rect(viewport),
                );
            }
            painter.node(&format!("{prefix}{order:05}"), layer, bounds)?;
        }
        if let Some((node, highlight, first)) = &state.popup {
            painter.popup(&root_key, layer_key, node, *highlight, *first)?;
        }
        if let Some((node, tip, at)) = &state.tooltip {
            painter.tooltip(&root_key, layer_key, node, tip, *at)?;
        }
        Ok(painter.draws)
    }
}

struct Painter<'a> {
    root: &'a UiRoot,
    laid: &'a layout::Laid,
    state: &'a UiRenderState,
    text: &'a dyn UiTextBackend,
    textures: &'a BTreeMap<String, Arc<Texture>>,
    viewport: [u32; 2],
    draws: Vec<Draw>,
    /// Border box of the most recently painted instance of each node, for
    /// scale pivots of ancestors.
    latest: Vec<Option<Rect>>,
    /// Paint transform of the node being painted (`UiStyle::scale`).
    xf: PaintTransform,
}
