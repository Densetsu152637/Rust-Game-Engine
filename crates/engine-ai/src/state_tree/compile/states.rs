//! Compiling states: the root, child states, conditions and tasks.
use super::{
    Builder, Completion, Cond, MoveTarget, Selection, StateDef, TaskDef, TaskKind, numeric,
    params_of, st_codes,
};
use crate::{
    behavior_tree::compile::{NativeSite, Operator, Params, valid_event_name, valid_native_name},
    blackboard::BbValue,
    state_tree::kind::{
        MAX_CHILDREN, MAX_CONDITIONS, MAX_DEPTH, MAX_EVALUATORS, MAX_TASKS, MAX_TRANSITIONS, node,
        port,
    },
};
use engine_graph::{GraphDiagnostic, PortType, codes};
use serde_json::Value;

impl Builder<'_> {
    pub(super) fn visit_root(&mut self, root: &str) {
        let evaluators = self.index.targets(root, port::EVALUATORS);
        if evaluators.len() > MAX_EVALUATORS {
            self.error(
                st_codes::EVALUATORS_LIMIT,
                format!("/nodes/{root}"),
                format!("more than {MAX_EVALUATORS} evaluators"),
            );
        }
        for id in evaluators {
            if let Some(evaluator) = self.evaluator(id) {
                self.evaluators.push(evaluator);
            }
        }
        let children = self.index.targets(root, port::CHILDREN);
        if children.is_empty() {
            self.error(
                st_codes::ROOT_EMPTY,
                format!("/nodes/{root}"),
                "the tree needs at least one top-level state",
            );
        }
        if children.len() > MAX_CHILDREN {
            self.error(
                st_codes::CHILDREN_LIMIT,
                format!("/nodes/{root}"),
                format!("more than {MAX_CHILDREN} top-level states"),
            );
        }
        for id in children {
            if let Some(index) = self.visit_state(id, None, 0) {
                self.top.push(index);
            }
        }
    }

    /// Depth-first, pre-order, children in edge order. Returns the state index.
    pub(super) fn visit_state(
        &mut self,
        id: &str,
        parent: Option<usize>,
        depth: usize,
    ) -> Option<usize> {
        if depth >= MAX_DEPTH {
            self.error(
                st_codes::DEPTH,
                format!("/nodes/{id}"),
                format!("state nesting exceeds {MAX_DEPTH} levels"),
            );
            return None;
        }
        let node = self.index.node(id)?;
        let p = params_of(node)?;
        let selection = self.keep(p.str("selection").map(|s| match s {
            "children_or_self" => Selection::ChildrenOrSelf,
            "self" => Selection::SelfOnly,
            _ => Selection::ChildrenInOrder,
        }))?;
        let completion = self.keep(p.str("completion").map(|s| match s {
            "all" => Completion::All,
            _ => Completion::Any,
        }))?;
        let enter = self.conditions(id);
        let tasks = self.tasks(id);
        let index = self.states.len();
        self.states.push(StateDef {
            id: id.to_owned(),
            parent,
            depth,
            children: Vec::new(),
            selection,
            completion,
            enter,
            tasks,
            transitions: Vec::new(),
        });
        let transitions = self.index.targets(id, port::TRANSITIONS);
        if transitions.len() > MAX_TRANSITIONS {
            self.error(
                st_codes::TRANSITIONS_LIMIT,
                format!("/nodes/{id}"),
                format!("more than {MAX_TRANSITIONS} transitions"),
            );
        }
        for transition in transitions {
            if let Some(def) = self.transition(transition, index) {
                let slot = self.transitions.len();
                self.transitions.push(def);
                self.states[index].transitions.push(slot);
            }
        }
        let targets = self.index.targets(id, port::CHILDREN);
        if targets.len() > MAX_CHILDREN {
            self.error(
                st_codes::CHILDREN_LIMIT,
                format!("/nodes/{id}"),
                format!("more than {MAX_CHILDREN} child states"),
            );
        }
        let mut children = Vec::with_capacity(targets.len());
        for target in targets {
            if let Some(child) = self.visit_state(target, Some(index), depth + 1) {
                children.push(child);
            }
        }
        self.states[index].children = children;
        Some(index)
    }

    pub(super) fn conditions(&mut self, owner: &str) -> Vec<Cond> {
        let ids = self.index.targets(owner, port::CONDITIONS);
        if ids.len() > MAX_CONDITIONS {
            self.error(
                st_codes::CONDITIONS_LIMIT,
                format!("/nodes/{owner}"),
                format!("more than {MAX_CONDITIONS} conditions"),
            );
        }
        let mut out = Vec::new();
        for id in ids {
            let Some(node) = self.index.node(id) else {
                continue;
            };
            let Some(p) = params_of(node) else {
                continue;
            };
            let parsed = self.condition(&p);
            if let Some(condition) = self.keep(parsed) {
                out.push(condition);
            }
        }
        out
    }

    pub(super) fn condition(&self, p: &Params<'_>) -> Result<Cond, GraphDiagnostic> {
        let key = p.str("key")?.to_owned();
        let ty = self.key_type(&key).ok_or_else(|| {
            GraphDiagnostic::new(codes::PARAM_VARIABLE, p.path("key"), "unknown variable")
        })?;
        let op = match p.str("operator")? {
            "is_set" => Operator::IsSet,
            "is_not_set" => Operator::IsNotSet,
            "eq" => Operator::Eq,
            "ne" => Operator::Ne,
            "lt" => Operator::Lt,
            "le" => Operator::Le,
            "gt" => Operator::Gt,
            _ => Operator::Ge,
        };
        let value = if matches!(op, Operator::IsSet | Operator::IsNotSet) {
            None
        } else {
            if matches!(
                op,
                Operator::Lt | Operator::Le | Operator::Gt | Operator::Ge
            ) && !numeric(&ty)
            {
                return Err(GraphDiagnostic::new(
                    st_codes::CONDITION_OPERATOR,
                    p.path("operator"),
                    format!("ordering needs an int or float key, {key:?} is {ty:?}"),
                ));
            }
            let raw = p.json("value").ok_or_else(|| {
                GraphDiagnostic::new(
                    st_codes::CONDITION_VALUE,
                    p.path("value"),
                    "this operator compares against a value",
                )
            })?;
            Some(BbValue::from_json(&ty, raw).ok_or_else(|| {
                GraphDiagnostic::new(
                    st_codes::CONDITION_VALUE,
                    p.path("value"),
                    format!("value is not a {ty:?}"),
                )
            })?)
        };
        Ok(Cond { key, op, value })
    }

    pub(super) fn tasks(&mut self, owner: &str) -> Vec<TaskDef> {
        let ids = self.index.targets(owner, port::TASKS);
        if ids.len() > MAX_TASKS {
            self.error(
                st_codes::TASKS_LIMIT,
                format!("/nodes/{owner}"),
                format!("more than {MAX_TASKS} tasks"),
            );
        }
        let mut out = Vec::new();
        for id in ids {
            let Some(node) = self.index.node(id) else {
                continue;
            };
            let Some(p) = params_of(node) else {
                continue;
            };
            let parsed = self.task(node.node_type.as_str(), &p);
            if let Some(task) = self.keep(parsed) {
                out.push(task);
            }
        }
        out
    }

    pub(super) fn task(
        &mut self,
        node_type: &str,
        p: &Params<'_>,
    ) -> Result<TaskDef, GraphDiagnostic> {
        let kind = match node_type {
            node::WAIT => TaskKind::Wait {
                seconds: p.f64("seconds")?,
            },
            node::SET_BLACKBOARD => {
                let key = p.str("key")?.to_owned();
                let value = self.constant(p, &key)?;
                TaskKind::SetBlackboard { key, value }
            }
            node::CLEAR_BLACKBOARD => TaskKind::ClearBlackboard {
                key: p.str("key")?.to_owned(),
            },
            node::EMIT_EVENT => {
                let (event, payload) = self.event(p)?;
                TaskKind::EmitEvent { event, payload }
            }
            node::MOVE_TO => {
                let target = self.move_target(p)?;
                self.uses_move_to = true;
                TaskKind::MoveTo {
                    target,
                    timeout: p.f64("timeout")?,
                }
            }
            node::NATIVE_TASK => {
                let site = self.native(p)?;
                self.task_names.insert(site.name.clone());
                TaskKind::Native(site)
            }
            other => {
                return Err(GraphDiagnostic::new(
                    codes::NODE_UNKNOWN_TYPE,
                    format!("/nodes/{}", p.id),
                    format!("{other:?} is not a state tree task type"),
                ));
            }
        };
        Ok(TaskDef {
            id: p.id.to_owned(),
            considered: p.bool("considered")?,
            kind,
        })
    }

    pub(super) fn constant(&self, p: &Params<'_>, key: &str) -> Result<BbValue, GraphDiagnostic> {
        let ty = self.key_type(key).ok_or_else(|| {
            GraphDiagnostic::new(codes::PARAM_VARIABLE, p.path("key"), "unknown variable")
        })?;
        let value = p.json("value").ok_or_else(|| p.missing("value"))?;
        BbValue::from_json(&ty, value).ok_or_else(|| {
            GraphDiagnostic::new(
                st_codes::VALUE_TYPE,
                p.path("value"),
                format!("value is not a {ty:?}"),
            )
        })
    }

    pub(super) fn event(&self, p: &Params<'_>) -> Result<(String, Value), GraphDiagnostic> {
        let event = p.str("event")?;
        if !valid_event_name(event) {
            return Err(GraphDiagnostic::new(
                st_codes::EVENT_NAME,
                p.path("event"),
                "event names are 1-128 characters without control characters",
            ));
        }
        let payload = p.json("payload").cloned().unwrap_or(Value::Null);
        if !(payload.is_object() || payload.is_null()) {
            return Err(GraphDiagnostic::new(
                st_codes::EVENT_PAYLOAD,
                p.path("payload"),
                "payload must be a JSON object",
            ));
        }
        Ok((event.to_owned(), payload))
    }

    pub(super) fn move_target(&self, p: &Params<'_>) -> Result<MoveTarget, GraphDiagnostic> {
        let literal = p.json("target");
        let key = p.json("key").and_then(Value::as_str);
        match (literal, key) {
            (Some(value), None) => match BbValue::from_json(&PortType::Vec3, value) {
                Some(BbValue::Vec3(v)) => Ok(MoveTarget::Point(v)),
                _ => Err(GraphDiagnostic::new(
                    st_codes::MOVE_TARGET,
                    p.path("target"),
                    "target must be [x, y, z]",
                )),
            },
            (None, Some(key)) => {
                if self.key_type(key) == Some(PortType::Vec3) {
                    Ok(MoveTarget::Key(key.to_owned()))
                } else {
                    Err(GraphDiagnostic::new(
                        st_codes::MOVE_TARGET,
                        p.path("key"),
                        "the key must be a vec3 variable",
                    ))
                }
            }
            _ => Err(GraphDiagnostic::new(
                st_codes::MOVE_TARGET,
                format!("/nodes/{}", p.id),
                "set exactly one of target and key",
            )),
        }
    }

    pub(super) fn native(&mut self, p: &Params<'_>) -> Result<NativeSite, GraphDiagnostic> {
        let name = p.str("name")?;
        if !valid_native_name(name) {
            return Err(GraphDiagnostic::new(
                st_codes::NATIVE_NAME,
                p.path("name"),
                "native names are 1-128 characters of letters, digits, '_', '-', '.' or ':'",
            ));
        }
        let site = self.native_sites;
        self.native_sites += 1;
        Ok(NativeSite {
            site,
            name: name.to_owned(),
            params: p.json("params").cloned().unwrap_or(Value::Null),
        })
    }
}
