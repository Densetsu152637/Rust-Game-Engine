//! The dialogue compiler: validated graph document to [`Dialogue`] steps.
use super::{Compare, Condition, Dialogue, MAX_OPTIONS, Step, dlg_codes, node, shared_kind};
use engine_graph::{GraphDiagnostic, GraphDocument, GraphIndex, PortType, codes, value_conforms};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

type Variables = BTreeMap<String, (PortType, Option<Value>)>;
type Params = BTreeMap<String, Value>;
/// Node ids in step order and each id's step index.
type Order<'a> = (Vec<&'a str>, BTreeMap<&'a str, usize>);

pub(super) fn check_document(document: &GraphDocument) -> Vec<GraphDiagnostic> {
    build(document).err().unwrap_or_default()
}

fn text_ok(text: &str) -> bool {
    !text.is_empty() && text.len() <= 128 && !text.chars().any(char::is_control)
}

/// A string parameter, empty when absent or not a string.
fn param_str<'p>(params: &'p Params, name: &str) -> &'p str {
    params.get(name).and_then(Value::as_str).unwrap_or_default()
}

pub(super) fn build(doc: &GraphDocument) -> Result<Dialogue, Vec<GraphDiagnostic>> {
    let index = GraphIndex::new(doc);
    let registry = &shared_kind().registry;
    let (order, slot) = order_nodes(doc, &index)?;
    let variables: Variables = doc
        .variables
        .iter()
        .map(|v| (v.name.clone(), (v.ty.clone(), v.default.clone())))
        .collect();
    let mut builder = StepBuilder {
        index: &index,
        slot: &slot,
        variables: &variables,
        diagnostics: Vec::new(),
        quests: BTreeSet::new(),
        items: BTreeSet::new(),
    };
    let mut steps = Vec::new();
    for &id in &order {
        // The kind check runs only on graphs whose edges all name existing nodes.
        let Some(node) = index.node(id) else {
            continue;
        };
        let Some(def) = registry.get(&node.node_type) else {
            continue;
        };
        let params = def.effective_params(node);
        steps.push(builder.step(id, &node.node_type, &params));
    }
    let StepBuilder {
        diagnostics,
        quests,
        items,
        ..
    } = builder;
    if !diagnostics.is_empty() {
        return Err(diagnostics);
    }
    let first = match steps.first() {
        Some(Step::Jump(next)) => *next,
        _ => 0,
    };
    Ok(Dialogue {
        steps,
        ids: order.iter().map(|s| (*s).to_owned()).collect(),
        first,
        variables,
        quests,
        items,
    })
}

/// Node ids depth-first from the root, so ids and steps are in a stable order, and each
/// id's step index.
fn order_nodes<'a>(
    doc: &'a GraphDocument,
    index: &GraphIndex<'a>,
) -> Result<Order<'a>, Vec<GraphDiagnostic>> {
    let mut order: Vec<&str> = Vec::new();
    let mut slot: BTreeMap<&str, usize> = BTreeMap::new();
    let Some(root) = doc.nodes.iter().find(|n| n.node_type == node::START) else {
        return Err(vec![GraphDiagnostic::new(
            codes::ROOT_MISSING,
            "",
            "no start node",
        )]);
    };
    let mut stack = vec![root.id.as_str()];
    while let Some(id) = stack.pop() {
        if slot.contains_key(id) {
            continue;
        }
        slot.insert(id, order.len());
        order.push(id);
        if index.node(id).is_none() {
            continue;
        }
        let mut children: Vec<&str> = Vec::new();
        for port in ["next", "options"] {
            children.extend(index.targets(id, port));
        }
        stack.extend(children.into_iter().rev());
    }
    Ok((order, slot))
}

/// Compiles nodes to steps, collecting diagnostics and the quest and item ids referenced.
struct StepBuilder<'a> {
    index: &'a GraphIndex<'a>,
    slot: &'a BTreeMap<&'a str, usize>,
    variables: &'a Variables,
    diagnostics: Vec<GraphDiagnostic>,
    quests: BTreeSet<String>,
    items: BTreeSet<String>,
}

impl StepBuilder<'_> {
    fn error(&mut self, code: &str, id: &str, message: String) {
        self.diagnostics
            .push(GraphDiagnostic::new(code, format!("/nodes/{id}"), message));
    }

    /// Step index of the first node connected to `port` of `id` (0 when unconnected).
    fn next_of(&self, id: &str, port: &str) -> usize {
        self.index
            .targets(id, port)
            .first()
            .and_then(|t| self.slot.get(t).copied())
            .unwrap_or(0)
    }

    fn check_text(&mut self, id: &str, params: &Params) {
        if !text_ok(param_str(params, "text")) {
            self.error(
                dlg_codes::TEXT,
                id,
                "text must be a non-empty key of at most 128 characters".into(),
            );
        }
    }

    fn step(&mut self, id: &str, node_type: &str, params: &Params) -> Step {
        let text = |name: &str| param_str(params, name);
        match node_type {
            node::START => Step::Jump(self.next_of(id, "next")),
            node::LINE => {
                self.check_text(id, params);
                Step::Line {
                    speaker: text("speaker").to_owned(),
                    text: text("text").to_owned(),
                    next: self.next_of(id, "next"),
                }
            }
            node::CHOICE => self.choice(id, params),
            node::OPTION => {
                self.check_text(id, params);
                let conditions = self.conditions(id, params);
                Step::Option {
                    text: text("text").to_owned(),
                    conditions,
                    next: self.next_of(id, "next"),
                }
            }
            node::SET_VARIABLE => self.set_variable(id, params),
            node::EMIT_EVENT => self.emit(id, params),
            node::START_QUEST => {
                self.quests.insert(text("quest").to_owned());
                Step::StartQuest {
                    quest: text("quest").to_owned(),
                    next: self.next_of(id, "next"),
                }
            }
            node::GIVE_ITEM => {
                self.items.insert(text("item").to_owned());
                Step::GiveItem {
                    item: text("item").to_owned(),
                    count: params.get("count").and_then(Value::as_u64).unwrap_or(1) as u32,
                    next: self.next_of(id, "next"),
                }
            }
            node::JUMP => self.jump(id, params),
            _ => Step::End(text("reason").to_owned()),
        }
    }

    fn choice(&mut self, id: &str, params: &Params) -> Step {
        let options: Vec<usize> = self
            .index
            .targets(id, "options")
            .into_iter()
            .filter_map(|t| self.slot.get(t).copied())
            .collect();
        if options.is_empty() {
            self.error(
                dlg_codes::CHOICE_EMPTY,
                id,
                "a choice needs at least one option".into(),
            );
        }
        if options.len() > MAX_OPTIONS {
            self.error(
                dlg_codes::CHOICE_LIMIT,
                id,
                format!("more than {MAX_OPTIONS} options"),
            );
        }
        let prompt = param_str(params, "prompt");
        if !prompt.is_empty() && !text_ok(prompt) {
            self.error(dlg_codes::TEXT, id, "prompt must be a valid key".into());
        }
        Step::Choice {
            prompt: (!prompt.is_empty()).then(|| prompt.to_owned()),
            options,
        }
    }

    /// Parses and checks an option's `conditions` array.
    fn conditions(&mut self, id: &str, params: &Params) -> Vec<Condition> {
        let mut conditions = Vec::new();
        match params.get("conditions") {
            None | Some(Value::Null) => {}
            Some(Value::Array(list)) if list.len() <= 8 => {
                for raw in list {
                    match serde_json::from_value::<Condition>(raw.clone()) {
                        Ok(condition) => {
                            self.check_condition(id, &condition);
                            conditions.push(condition);
                        }
                        Err(e) => self.error(dlg_codes::CONDITION, id, e.to_string()),
                    }
                }
            }
            Some(_) => self.error(
                dlg_codes::CONDITION,
                id,
                "conditions must be an array of at most 8 objects".into(),
            ),
        }
        conditions
    }

    fn check_condition(&mut self, id: &str, condition: &Condition) {
        match condition {
            Condition::Variable {
                key,
                operator,
                value,
            } => {
                check_variable(self.variables, key, *operator, value.as_ref())
                    .unwrap_or_else(|m| self.error(dlg_codes::CONDITION, id, m));
            }
            Condition::Quest { quest, .. } => {
                self.quests.insert(quest.clone());
            }
            Condition::Item { item, count } => {
                if *count == 0 || !text_ok(item) {
                    self.error(
                        dlg_codes::CONDITION,
                        id,
                        "item conditions need an item and a count of at least 1".into(),
                    );
                }
                self.items.insert(item.clone());
            }
        }
    }

    fn set_variable(&mut self, id: &str, params: &Params) -> Step {
        let key = param_str(params, "key").to_owned();
        let value = params.get("value").cloned().unwrap_or(Value::Null);
        match self.variables.get(&key) {
            Some((ty, _)) if value_conforms(ty, &value) => {}
            _ => self.error(
                dlg_codes::VALUE_TYPE,
                id,
                format!("value does not fit variable {key:?}"),
            ),
        }
        Step::SetVariable {
            key,
            value,
            next: self.next_of(id, "next"),
        }
    }

    fn emit(&mut self, id: &str, params: &Params) -> Step {
        let event = param_str(params, "event");
        if !text_ok(event) {
            self.error(
                dlg_codes::EVENT_NAME,
                id,
                "event names are 1-128 characters".into(),
            );
        }
        let payload = params.get("payload").cloned().unwrap_or(Value::Null);
        if !(payload.is_null() || payload.is_object()) {
            self.error(
                dlg_codes::EVENT_PAYLOAD,
                id,
                "payload must be a JSON object".into(),
            );
        }
        Step::Emit {
            event: event.to_owned(),
            payload,
            next: self.next_of(id, "next"),
        }
    }

    fn jump(&mut self, id: &str, params: &Params) -> Step {
        let target = param_str(params, "target");
        let ok = self
            .index
            .node(target)
            .is_some_and(|t| !matches!(t.node_type.as_str(), node::START | node::OPTION));
        if !ok || !self.slot.contains_key(target) {
            self.error(
                dlg_codes::JUMP_TARGET,
                id,
                format!("{target:?} is not a line, choice or action node of this dialogue"),
            );
        }
        Step::Jump(self.slot.get(target).copied().unwrap_or(0))
    }
}

fn check_variable(
    variables: &Variables,
    key: &str,
    operator: Compare,
    value: Option<&Value>,
) -> Result<(), String> {
    let (ty, _) = variables
        .get(key)
        .ok_or_else(|| format!("unknown variable {key:?}"))?;
    if matches!(operator, Compare::IsSet | Compare::IsNotSet) {
        return Ok(());
    }
    let value = value.ok_or("this operator compares against a value")?;
    if !value_conforms(ty, value) {
        return Err(format!("value does not fit variable {key:?}"));
    }
    let ordering = matches!(
        operator,
        Compare::Lt | Compare::Le | Compare::Gt | Compare::Ge
    );
    if ordering && !matches!(ty, PortType::Int | PortType::Float) {
        return Err("ordering needs an int or float variable".into());
    }
    Ok(())
}
