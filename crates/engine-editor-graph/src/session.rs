use engine_graph::{
    GraphDiagnostic, GraphDocument, GraphEdit, GraphKind, Strictness, apply_edits, validate,
};

/// A graph editing transaction boundary. UI previews never mutate this document.
///
/// ```
/// use engine_editor_graph::GraphSession;
/// use engine_graph::{GraphDocument, GraphEdit, GraphKind, NodeTypeDef, NodeTypeRegistry};
///
/// let registry = NodeTypeRegistry::new().with(NodeTypeDef::new("wait", "task", "Waits"));
/// let kind = GraphKind::new("demo", "Demo", registry);
/// let mut session = GraphSession::new(GraphDocument::new("demo"), kind).unwrap();
/// let add = r#"{"op":"add_node","id":"a","node_type":"wait"}"#;
/// session.apply(&[serde_json::from_str::<GraphEdit>(add).unwrap()]).unwrap();
/// assert!(session.is_dirty() && session.can_undo());
/// session.undo();
/// assert!(session.document().nodes.is_empty() && session.can_redo());
/// ```
#[must_use]
pub struct GraphSession {
    document: GraphDocument,
    kind: GraphKind,
    undo: Vec<GraphDocument>,
    redo: Vec<GraphDocument>,
    saved: GraphDocument,
    read_only: bool,
}
impl GraphSession {
    /// Starts a session on `document`, which counts as saved.
    ///
    /// # Errors
    ///
    /// Returns a `graph.kind.mismatch` diagnostic when `document.kind` is not
    /// `kind.name`. An otherwise invalid document is accepted, so it can be repaired.
    pub fn new(document: GraphDocument, kind: GraphKind) -> Result<Self, Vec<GraphDiagnostic>> {
        if document.kind != kind.name {
            return Err(vec![GraphDiagnostic::new(
                "graph.kind.mismatch",
                "/kind",
                "Document and schema kinds differ",
            )]);
        }
        Ok(Self {
            saved: document.clone(),
            document,
            kind,
            undo: Vec::new(),
            redo: Vec::new(),
            read_only: false,
        })
    }
    /// The current document.
    pub fn document(&self) -> &GraphDocument {
        &self.document
    }
    /// The graph kind the session validates against.
    pub fn kind(&self) -> &GraphKind {
        &self.kind
    }
    /// Full-validation diagnostics of the current document.
    pub fn diagnostics(&self) -> Vec<GraphDiagnostic> {
        validate(&self.document, &self.kind, Strictness::Complete)
    }
    /// Whether the document differs from the last saved state.
    pub fn is_dirty(&self) -> bool {
        self.document != self.saved
    }
    /// Whether edits, undo and redo are refused.
    pub fn is_read_only(&self) -> bool {
        self.read_only
    }
    /// Refuses (`true`) or allows (`false`) edits, undo and redo.
    pub fn set_read_only(&mut self, value: bool) {
        self.read_only = value;
    }
    /// Whether [`undo`](Self::undo) would change the document.
    pub fn can_undo(&self) -> bool {
        !self.read_only && !self.undo.is_empty()
    }
    /// Whether [`redo`](Self::redo) would change the document.
    pub fn can_redo(&self) -> bool {
        !self.read_only && !self.redo.is_empty()
    }
    /// Applies `edits` as one undoable step, checking structure only.
    ///
    /// A batch that leaves the document unchanged records no undo step. At most 64
    /// undo steps are kept.
    ///
    /// # Errors
    ///
    /// Returns `graph.editor.read_only` when the session is read only, otherwise the
    /// diagnostics of the first rejected edit. The document is unchanged on error.
    pub fn apply(&mut self, edits: &[GraphEdit]) -> Result<(), Vec<GraphDiagnostic>> {
        if self.read_only {
            return Err(vec![GraphDiagnostic::new(
                "graph.editor.read_only",
                "",
                "Graph is read only",
            )]);
        }
        let mut candidate = self.document.clone();
        apply_edits(&mut candidate, edits, &self.kind, Strictness::Structure)
            .map_err(|e| e.diagnostics)?;
        if candidate != self.document {
            self.undo
                .push(std::mem::replace(&mut self.document, candidate));
            if self.undo.len() > 64 {
                self.undo.remove(0);
            }
            self.redo.clear();
        }
        Ok(())
    }
    /// Restores the document before the last applied step; does nothing when
    /// [`can_undo`](Self::can_undo) is false.
    pub fn undo(&mut self) {
        if self.read_only {
            return;
        }
        if let Some(previous) = self.undo.pop() {
            self.redo
                .push(std::mem::replace(&mut self.document, previous));
        }
    }
    /// Re-applies the last undone step; does nothing when
    /// [`can_redo`](Self::can_redo) is false.
    pub fn redo(&mut self) {
        if self.read_only {
            return;
        }
        if let Some(next) = self.redo.pop() {
            self.undo.push(std::mem::replace(&mut self.document, next));
        }
    }
    pub(crate) fn mark_saved(&mut self) {
        self.saved = self.document.clone();
    }
}
