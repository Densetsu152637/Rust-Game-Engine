//! The editable document: history, selection and change notification.
use super::*;
use serde_json::Value;
use std::collections::VecDeque;

/// Change records kept for [`UiDocument::take_changes`] before the oldest drop.
const MAX_PENDING_CHANGES: usize = 256;

/// What a document change was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiChangeKind {
    /// An operation or batch was applied.
    Edit,
    /// A change was undone.
    Undo,
    /// A change was redone.
    Redo,
    /// The theme changed.
    Theme,
    /// The selection changed.
    Selection,
}

/// One document change, delivered to listeners and queued for
/// [`UiDocument::take_changes`].
#[derive(Clone, Debug, PartialEq)]
pub struct UiChange {
    /// Document generation after the change.
    pub generation: u64,
    /// What kind of change.
    pub kind: UiChangeKind,
    /// The edit's label.
    pub label: String,
    /// How the root changed.
    pub diff: UiDiff,
    /// Selection after the change.
    pub selection: Vec<String>,
}

type Listener = Box<dyn Fn(&UiChange) + Send + Sync>;

struct Step {
    label: String,
    root: UiRoot,
}

/// An editable UI tree with history, selection and change notification.
pub struct UiDocument {
    root: UiRoot,
    theme: Option<UiTheme>,
    selection: Vec<String>,
    generation: u64,
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    history_limit: usize,
    pending: VecDeque<UiChange>,
    listeners: Vec<(u64, Listener)>,
    next_listener: u64,
}

impl std::fmt::Debug for UiDocument {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UiDocument")
            .field("nodes", &self.root.tree.nodes.len())
            .field("generation", &self.generation)
            .field("undo", &self.undo.len())
            .field("redo", &self.redo.len())
            .field("selection", &self.selection)
            .finish()
    }
}

impl UiDocument {
    /// Wrap a validated root.
    ///
    /// # Errors
    ///
    /// `root` fails validation.
    pub fn new(root: UiRoot) -> Result<Self> {
        root.validate()?;
        Ok(Self {
            root,
            theme: None,
            selection: vec![],
            generation: 0,
            undo: VecDeque::new(),
            redo: vec![],
            history_limit: DEFAULT_UI_HISTORY,
            pending: VecDeque::new(),
            listeners: vec![],
            next_listener: 0,
        })
    }

    /// Parse the `data` of an `engine.UiRoot` component.
    ///
    /// # Errors
    ///
    /// `ui.tree.invalid` when `data` is not a root, or `root` fails validation.
    pub fn from_json(data: &Value) -> Result<Self> {
        let root: UiRoot = serde_json::from_value(data.clone())
            .map_err(|e| op_error("ui.tree.invalid", e.to_string()))?;
        Self::new(root)
    }

    /// The current root.
    pub fn root(&self) -> &UiRoot {
        &self.root
    }

    /// Take the root out of the document.
    pub fn into_root(self) -> UiRoot {
        self.root
    }

    /// The root as component JSON (omitting default values).
    pub fn to_json(&self) -> Value {
        self.root.to_json()
    }

    /// The document's theme.
    pub fn theme(&self) -> Option<&UiTheme> {
        self.theme.as_ref()
    }

    /// Attach (or clear) the theme previews of this document use. Themes are
    /// not part of the undo history.
    ///
    /// # Errors
    ///
    /// `ui.style.invalid`, `ui.style.selector` or `ui.theme.cycle` when the theme is invalid.
    /// A theme without `extends` can also give `ui.style.token_unknown`,
    /// `ui.style.keyframes_unknown` or `ui.style.cascade_budget`. On an error the
    /// current theme is kept.
    pub fn set_theme(&mut self, theme: Option<UiTheme>) -> Result<()> {
        if let Some(theme) = &theme {
            theme.validate()?;
        }
        if self.theme == theme {
            return Ok(());
        }
        self.theme = theme;
        self.generation += 1;
        self.notify(UiChange {
            generation: self.generation,
            kind: UiChangeKind::Theme,
            label: "theme".into(),
            diff: UiDiff::default(),
            selection: self.selection.clone(),
        });
        Ok(())
    }

    /// Increments on every edit, undo, redo and theme change.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    // ---- edits ----

    /// Apply one operation as one undo step.
    ///
    /// # Errors
    ///
    /// The operation cannot be applied; the document is unchanged.
    pub fn apply(&mut self, op: UiOp) -> Result<UiOpReport> {
        let label = op.name().to_owned();
        let mut reports = self.apply_labeled(&label, vec![op])?;
        Ok(reports.remove(0))
    }

    /// Apply `ops` atomically as ONE undo step.
    ///
    /// # Errors
    ///
    /// Any operation cannot be applied; the document is unchanged.
    pub fn apply_batch(&mut self, ops: Vec<UiOp>) -> Result<Vec<UiOpReport>> {
        let label = format!("batch of {}", ops.len());
        self.apply_labeled(&label, ops)
    }

    /// [`Self::apply_batch`] with a history label.
    ///
    /// # Errors
    ///
    /// Any operation cannot be applied; the document is unchanged.
    pub fn apply_labeled(&mut self, label: &str, ops: Vec<UiOp>) -> Result<Vec<UiOpReport>> {
        let (next, reports) = apply_ops(&self.root, &ops)?;
        if next == self.root {
            return Ok(reports);
        }
        let diff = diff_roots(&self.root, &next);
        let previous = std::mem::replace(&mut self.root, next);
        self.push_history(label, previous);
        self.redo.clear();
        for report in &reports {
            for (old, new) in &report.id_map {
                if report.op == "rename_node" {
                    for selected in &mut self.selection {
                        if selected == old {
                            *selected = new.clone();
                        }
                    }
                }
            }
        }
        self.prune_selection();
        self.generation += 1;
        self.notify(UiChange {
            generation: self.generation,
            kind: UiChangeKind::Edit,
            label: label.to_owned(),
            diff,
            selection: self.selection.clone(),
        });
        Ok(reports)
    }

    /// Validate `ops` against the current state without changing anything.
    ///
    /// # Errors
    ///
    /// The errors of [`apply_ops`].
    pub fn preview_ops(&self, ops: &[UiOp]) -> Result<(UiRoot, Vec<UiOpReport>)> {
        apply_ops(&self.root, ops)
    }

    fn push_history(&mut self, label: &str, root: UiRoot) {
        self.undo.push_back(Step {
            label: label.to_owned(),
            root,
        });
        while self.undo.len() > self.history_limit {
            self.undo.pop_front();
        }
    }

    // ---- history ----

    /// Whether there is something to undo.
    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    /// Whether there is something to redo.
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Number of undo steps held.
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// Number of redo steps held.
    pub fn redo_depth(&self) -> usize {
        self.redo.len()
    }

    /// Label of the step [`Self::undo`] would revert.
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.back().map(|s| s.label.as_str())
    }

    /// Label of the step redo would apply.
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|s| s.label.as_str())
    }

    /// Most undo steps kept.
    pub fn history_limit(&self) -> usize {
        self.history_limit
    }

    /// Bound the undo depth (1 to [`MAX_UI_HISTORY`]); older steps drop.
    pub fn set_history_limit(&mut self, limit: usize) {
        self.history_limit = limit.clamp(1, MAX_UI_HISTORY);
        while self.undo.len() > self.history_limit {
            self.undo.pop_front();
        }
        self.redo.truncate(self.history_limit);
    }

    /// Revert the last step; `false` when there is none.
    pub fn undo(&mut self) -> bool {
        let Some(step) = self.undo.pop_back() else {
            return false;
        };
        let diff = diff_roots(&self.root, &step.root);
        let current = std::mem::replace(&mut self.root, step.root);
        self.redo.push(Step {
            label: step.label.clone(),
            root: current,
        });
        self.after_history(UiChangeKind::Undo, step.label, diff);
        true
    }

    /// Re-apply the last undone step; `false` when there is none.
    pub fn redo(&mut self) -> bool {
        let Some(step) = self.redo.pop() else {
            return false;
        };
        let diff = diff_roots(&self.root, &step.root);
        let current = std::mem::replace(&mut self.root, step.root);
        self.undo.push_back(Step {
            label: step.label.clone(),
            root: current,
        });
        self.after_history(UiChangeKind::Redo, step.label, diff);
        true
    }

    fn after_history(&mut self, kind: UiChangeKind, label: String, diff: UiDiff) {
        self.prune_selection();
        self.generation += 1;
        self.notify(UiChange {
            generation: self.generation,
            kind,
            label,
            diff,
            selection: self.selection.clone(),
        });
    }

    // ---- selection ----

    /// IDs of the selected nodes.
    pub fn selection(&self) -> &[String] {
        &self.selection
    }

    /// Replace the selection; every ID must name a node. Duplicates collapse.
    ///
    /// # Errors
    ///
    /// An error naming the first ID that is not a node; the selection is unchanged.
    pub fn select(&mut self, ids: &[String]) -> Result<()> {
        let mut next: Vec<String> = Vec::with_capacity(ids.len());
        for id in ids {
            if self.root.tree.find(id).is_none() {
                return Err(unknown(id));
            }
            if !next.contains(id) {
                next.push(id.clone());
            }
        }
        if next != self.selection {
            self.selection = next;
            self.notify(UiChange {
                generation: self.generation,
                kind: UiChangeKind::Selection,
                label: "selection".into(),
                diff: UiDiff::default(),
                selection: self.selection.clone(),
            });
        }
        Ok(())
    }

    /// Clear the selection.
    pub fn clear_selection(&mut self) {
        let _ = self.select(&[]);
    }

    fn prune_selection(&mut self) {
        let nodes = &self.root.tree.nodes;
        self.selection
            .retain(|id| nodes.iter().any(|n| n.id == *id));
    }

    // ---- notification ----

    /// Register a callback run after every change.
    pub fn add_listener(&mut self, listener: impl Fn(&UiChange) + Send + Sync + 'static) -> u64 {
        self.next_listener += 1;
        self.listeners
            .push((self.next_listener, Box::new(listener)));
        self.next_listener
    }

    /// Remove the listener `id`; `true` if it was registered.
    pub fn remove_listener(&mut self, id: u64) -> bool {
        let before = self.listeners.len();
        self.listeners.retain(|(listener, _)| *listener != id);
        self.listeners.len() != before
    }

    /// Drain the queued change records (the newest 256 are kept).
    pub fn take_changes(&mut self) -> Vec<UiChange> {
        self.pending.drain(..).collect()
    }

    fn notify(&mut self, change: UiChange) {
        for (_, listener) in &self.listeners {
            listener(&change);
        }
        self.pending.push_back(change);
        while self.pending.len() > MAX_PENDING_CHANGES {
            self.pending.pop_front();
        }
    }

    /// What differs between the document and `other`.
    pub fn diff_from(&self, other: &UiRoot) -> UiDiff {
        diff_roots(other, &self.root)
    }
}
