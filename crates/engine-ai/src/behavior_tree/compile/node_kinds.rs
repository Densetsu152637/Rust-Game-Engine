//! Turns each graph node's parameters into its compiled [`NodeKind`] or [`Service`].
use super::{
    AbortMode, Builder, Condition, CooldownLock, MoveTarget, NativeSite, NodeKind, Operator,
    Params, Policy, Service, ServiceKind, bt_codes, valid_event_name, valid_native_name,
};
use crate::{
    behavior_tree::kind::{self, node, port},
    blackboard::BbValue,
};
use engine_graph::{GraphDiagnostic, GraphNode, NodeTypeDef, PortType, codes};
use serde_json::Value;

fn policy(text: &str) -> Policy {
    if text == "require_one" {
        Policy::RequireOne
    } else {
        Policy::RequireAll
    }
}

impl Builder<'_> {
    pub(super) fn node_kind(
        &mut self,
        node: &GraphNode,
        def: &NodeTypeDef,
        p: &Params<'_>,
    ) -> Option<NodeKind> {
        let result = self.try_node_kind(node, def, p);
        match result {
            Ok(kind) => Some(kind),
            Err(diagnostic) => {
                self.diagnostics.push(diagnostic);
                None
            }
        }
    }

    fn try_node_kind(
        &mut self,
        node: &GraphNode,
        _def: &NodeTypeDef,
        p: &Params<'_>,
    ) -> Result<NodeKind, GraphDiagnostic> {
        Ok(match node.node_type.as_str() {
            node::ROOT => NodeKind::Root,
            node::SEQUENCE => NodeKind::Sequence,
            node::SELECTOR => NodeKind::Selector,
            node::PARALLEL => NodeKind::Parallel {
                success: policy(p.str("success_policy")?),
                failure: policy(p.str("failure_policy")?),
            },
            node::RANDOM_SELECTOR => NodeKind::RandomSelector {
                seed: p.u64("seed")?,
            },
            node::INVERTER => NodeKind::Inverter,
            node::REPEAT => NodeKind::Repeat {
                count: p.u64("count")? as u32,
                stop_on_failure: p.bool("stop_on_failure")?,
            },
            node::RETRY => NodeKind::Retry {
                attempts: p.u64("attempts")? as u32,
            },
            node::COOLDOWN => NodeKind::Cooldown {
                duration: p.f64("duration")?,
                lock_on: match p.str("lock_on")? {
                    "success" => CooldownLock::Success,
                    "failure" => CooldownLock::Failure,
                    _ => CooldownLock::Any,
                },
            },
            node::TIME_LIMIT => NodeKind::TimeLimit {
                seconds: p.f64("seconds")?,
            },
            node::FORCE_SUCCESS => NodeKind::ForceSuccess,
            node::FORCE_FAILURE => NodeKind::ForceFailure,
            node::BLACKBOARD_CONDITION => NodeKind::Condition(self.condition(p)?),
            node::WAIT => NodeKind::Wait {
                seconds: p.f64("seconds")?,
            },
            node::SET_BLACKBOARD => {
                let key = p.str("key")?.to_owned();
                let value = self.constant(p, &key)?;
                NodeKind::SetBlackboard { key, value }
            }
            node::CLEAR_BLACKBOARD => NodeKind::ClearBlackboard {
                key: p.str("key")?.to_owned(),
            },
            node::EMIT_EVENT => {
                let (event, payload) = self.event(p)?;
                NodeKind::EmitEvent { event, payload }
            }
            node::MOVE_TO => {
                self.uses_move_to = true;
                NodeKind::MoveTo {
                    target: self.move_target(p)?,
                    timeout: p.f64("timeout")?,
                }
            }
            node::NATIVE_TASK => NodeKind::Native(self.native(p)?),
            other => {
                return Err(GraphDiagnostic::new(
                    codes::NODE_UNKNOWN_TYPE,
                    format!("/nodes/{}", node.id),
                    format!("{other:?} is not a behavior tree node type"),
                ));
            }
        })
    }

    fn constant(&self, p: &Params<'_>, key: &str) -> Result<BbValue, GraphDiagnostic> {
        let ty = self.key_type(key).ok_or_else(|| {
            GraphDiagnostic::new(codes::PARAM_VARIABLE, p.path("key"), "unknown variable")
        })?;
        let value = p.json("value").ok_or_else(|| p.missing("value"))?;
        BbValue::from_json(&ty, value).ok_or_else(|| {
            GraphDiagnostic::new(
                bt_codes::VALUE_TYPE,
                p.path("value"),
                format!("value is not a {ty:?}"),
            )
        })
    }

    fn condition(&self, p: &Params<'_>) -> Result<Condition, GraphDiagnostic> {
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
        let abort = match p.str("abort")? {
            "self" => AbortMode::SelfAbort,
            "lower_priority" => AbortMode::LowerPriority,
            "both" => AbortMode::Both,
            _ => AbortMode::None,
        };
        let value = if matches!(op, Operator::IsSet | Operator::IsNotSet) {
            None
        } else {
            if matches!(
                op,
                Operator::Lt | Operator::Le | Operator::Gt | Operator::Ge
            ) && !matches!(ty, PortType::Int | PortType::Float)
            {
                return Err(GraphDiagnostic::new(
                    bt_codes::CONDITION_OPERATOR,
                    p.path("operator"),
                    format!("ordering needs an int or float key, {key:?} is {ty:?}"),
                ));
            }
            let raw = p.json("value").ok_or_else(|| {
                GraphDiagnostic::new(
                    bt_codes::CONDITION_VALUE,
                    p.path("value"),
                    "this operator compares against a value",
                )
            })?;
            Some(BbValue::from_json(&ty, raw).ok_or_else(|| {
                GraphDiagnostic::new(
                    bt_codes::CONDITION_VALUE,
                    p.path("value"),
                    format!("value is not a {ty:?}"),
                )
            })?)
        };
        Ok(Condition {
            key,
            op,
            value,
            abort,
        })
    }

    fn event(&self, p: &Params<'_>) -> Result<(String, Value), GraphDiagnostic> {
        let event = p.str("event")?;
        if !valid_event_name(event) {
            return Err(GraphDiagnostic::new(
                bt_codes::EVENT_NAME,
                p.path("event"),
                "event names are 1-128 characters without control characters",
            ));
        }
        let payload = p.json("payload").cloned().unwrap_or(Value::Null);
        if !(payload.is_object() || payload.is_null()) {
            return Err(GraphDiagnostic::new(
                bt_codes::EVENT_PAYLOAD,
                p.path("payload"),
                "payload must be a JSON object",
            ));
        }
        Ok((event.to_owned(), payload))
    }

    fn move_target(&self, p: &Params<'_>) -> Result<MoveTarget, GraphDiagnostic> {
        let literal = p.json("target");
        let key = p.json("key").and_then(Value::as_str);
        match (literal, key) {
            (Some(value), None) => {
                let point = BbValue::from_json(&PortType::Vec3, value).ok_or_else(|| {
                    GraphDiagnostic::new(
                        bt_codes::MOVE_TARGET,
                        p.path("target"),
                        "target must be [x, y, z]",
                    )
                })?;
                match point {
                    BbValue::Vec3(v) => Ok(MoveTarget::Point(v)),
                    _ => unreachable!("parsed as Vec3"),
                }
            }
            (None, Some(key)) => {
                if self.key_type(key) == Some(PortType::Vec3) {
                    Ok(MoveTarget::Key(key.to_owned()))
                } else {
                    Err(GraphDiagnostic::new(
                        bt_codes::MOVE_TARGET,
                        p.path("key"),
                        "the key must be a vec3 variable",
                    ))
                }
            }
            _ => Err(GraphDiagnostic::new(
                bt_codes::MOVE_TARGET,
                format!("/nodes/{}", p.id),
                "set exactly one of target and key",
            )),
        }
    }

    fn native(&mut self, p: &Params<'_>) -> Result<NativeSite, GraphDiagnostic> {
        let name = p.str("name")?;
        if !valid_native_name(name) {
            return Err(GraphDiagnostic::new(
                bt_codes::NATIVE_NAME,
                p.path("name"),
                "native names are 1-128 characters of letters, digits, '_', '-', '.' or ':'",
            ));
        }
        self.native_names.insert(name.to_owned());
        let site = self.native_sites;
        self.native_sites += 1;
        Ok(NativeSite {
            site,
            name: name.to_owned(),
            params: p.json("params").cloned().unwrap_or(Value::Null),
        })
    }

    pub(super) fn services(&mut self, node: &GraphNode) -> Vec<Service> {
        let mut services = Vec::new();
        for id in self.index.targets(node.id.as_str(), port::SERVICES) {
            let Some(service) = self.index.node(id) else {
                continue;
            };
            let Some(def) = kind::shared_kind().registry.get(&service.node_type) else {
                continue;
            };
            let p = Params {
                values: def.effective_params(service),
                id: service.id.as_str(),
            };
            match self.service(service, &p) {
                Ok(service) => services.push(service),
                Err(diagnostic) => self.diagnostics.push(diagnostic),
            }
        }
        services
    }

    fn service(&mut self, node: &GraphNode, p: &Params<'_>) -> Result<Service, GraphDiagnostic> {
        let kind = match node.node_type.as_str() {
            node::NATIVE_SERVICE => ServiceKind::Native(self.native(p)?),
            node::SET_BLACKBOARD_SERVICE => {
                let key = p.str("key")?.to_owned();
                let value = self.constant(p, &key)?;
                ServiceKind::SetBlackboard { key, value }
            }
            node::EMIT_EVENT_SERVICE => {
                let (event, payload) = self.event(p)?;
                ServiceKind::EmitEvent { event, payload }
            }
            other => {
                return Err(GraphDiagnostic::new(
                    codes::NODE_UNKNOWN_TYPE,
                    format!("/nodes/{}", node.id),
                    format!("{other:?} is not a service"),
                ));
            }
        };
        Ok(Service {
            id: node.id.as_str().to_owned(),
            interval: p.f64("interval")?,
            kind,
        })
    }
}
