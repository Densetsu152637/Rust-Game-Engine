//! Assistive-technology requests and the accessibility tree of `GameUi`.
//! Requests apply through the same functions as keyboard and pointer input
//! (`activate`, `select`, `close_dialog`, `scroll_to`), so the same widget
//! events fire.
#![deny(clippy::too_many_lines)]

use super::*;

mod request;
mod reveal;

/// Longest root or node ID accepted in a request.
const MAX_ID: usize = 256;

impl GameUi {
    /// Build the accessibility tree on every tick (enabled by the platform
    /// bridge when an assistive technology connects, or by the settings).
    pub fn set_accessibility(&mut self, enabled: bool) {
        self.access.enabled = enabled;
        if !enabled && !self.access.hint {
            self.access.tree = None;
        }
    }

    /// Whether the accessibility tree is built: a bridge asked for it or a screen reader is declared.
    pub fn accessibility_enabled(&self) -> bool {
        self.access.enabled || self.access.hint
    }

    pub(crate) fn set_accessibility_hint(&mut self, hint: bool) {
        self.access.hint = hint;
        if !hint && !self.access.enabled {
            self.access.tree = None;
        }
    }

    /// The tree of the last tick; `None` until accessibility is enabled and a
    /// tick has run.
    pub fn accessibility_tree(&self) -> Option<&AccessTree> {
        self.access.tree.as_ref()
    }

    /// Queue an assistive-technology request for the next tick.
    ///
    /// # Errors
    ///
    /// `ui.access.invalid` for a target ID, text or numeric value out of bounds, or
    /// `ui.access.overflow` when 64 requests are already queued.
    pub fn request_access(&mut self, request: UiAccessRequest) -> Result<()> {
        let bad = |why: &str| Err(Error::new("ui.access.invalid", why.to_owned()));
        if request.target.root.len() > MAX_ID || request.target.node.len() > MAX_ID {
            return bad("Accessibility target ID too long");
        }
        match &request.action {
            UiAccessAction::SetText(text) if text.len() > MAX_UI_TEXT => {
                return bad("Accessibility text exceeds 4096 bytes");
            }
            UiAccessAction::SetNumeric(v) if !v.is_finite() => {
                return bad("Accessibility value must be finite");
            }
            _ => {}
        }
        if self.access.requests.len() >= MAX_ACCESS_REQUESTS {
            return Err(Error::new(
                "ui.access.overflow",
                "More than 64 accessibility requests queued in one tick",
            ));
        }
        self.access.requests.push_back(request);
        Ok(())
    }

    /// What became of the requests applied since the last call (at most 64).
    pub fn take_access_outcomes(&mut self) -> Vec<UiAccessOutcome> {
        std::mem::take(&mut self.access.outcomes)
    }

    pub(super) fn apply_access(
        &mut self,
        roots: &mut [(String, UiRoot)],
        frame: &Frame,
        events: &mut Vec<UiWidgetEvent>,
    ) {
        while let Some(request) = self.access.requests.pop_front() {
            let status = self.apply_request(roots, frame, &request, events);
            if self.access.outcomes.len() >= MAX_ACCESS_OUTCOMES {
                self.access.outcomes.remove(0);
            }
            self.access
                .outcomes
                .push(UiAccessOutcome { request, status });
        }
    }

    pub(super) fn build_access(&mut self, roots: &[(String, UiRoot)], frame: &Frame) {
        if !self.accessibility_enabled() {
            return;
        }
        let tree = {
            let popup = self.popup.as_ref().and_then(|p| {
                let t = frame.find(&p.key)?;
                popup_geometry(roots, &frame.targets[t], p, frame.viewport)
                    .map(|geometry| (&p.key, geometry))
            });
            AccessTree::build(&AccessInput {
                roots,
                frames: frame.roots.iter().map(|rf| (rf.root, &rf.laid)).collect(),
                focus: self.focus.as_ref(),
                popup,
                modal: frame
                    .modal
                    .map(|m| (frame.targets[m].frame, frame.targets[m].node)),
                viewport: frame.viewport,
                scale: self.scale(),
                item_texts: &self.item_texts,
            })
        };
        self.access.tree = Some(tree);
    }
}

/// Frame index and node index of `node_id` in root `root`.
fn locate(
    roots: &[(String, UiRoot)],
    frame: &Frame,
    root: &str,
    node_id: &str,
) -> Option<(usize, usize)> {
    let f = frame.roots.iter().position(|rf| roots[rf.root].0 == root)?;
    let n = *frame.roots[f].laid.hierarchy.index.get(node_id)?;
    Some((f, n))
}
