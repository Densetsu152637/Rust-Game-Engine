//! Compiling evaluators.
use super::{Builder, ComputeOp, EvalKind, EvaluatorDef, numeric, params_of, st_codes};
use crate::{behavior_tree::compile::Params, state_tree::kind::node};
use engine_graph::{GraphDiagnostic, PortType, codes};
use serde_json::Value;

impl Builder<'_> {
    pub(super) fn evaluator(&mut self, id: &str) -> Option<EvaluatorDef> {
        let node = self.index.node(id)?;
        let p = params_of(node)?;
        let parsed = self.try_evaluator(node.node_type.as_str(), &p);
        self.keep(parsed)
    }

    pub(super) fn evaluator_error(p: &Params<'_>, name: &str, message: &str) -> GraphDiagnostic {
        GraphDiagnostic::new(st_codes::EVALUATOR, p.path(name), message)
    }

    pub(super) fn try_evaluator(
        &mut self,
        node_type: &str,
        p: &Params<'_>,
    ) -> Result<EvaluatorDef, GraphDiagnostic> {
        let kind = match node_type {
            node::COPY_EVALUATOR => {
                let key = p.str("key")?.to_owned();
                let key_ty = self.key_type(&key);
                let input = p.json("input").and_then(Value::as_str);
                let from = p.json("from").and_then(Value::as_str);
                match (input, from) {
                    (Some(input), None) => {
                        if input.is_empty() || input.chars().any(char::is_control) {
                            return Err(Self::evaluator_error(
                                p,
                                "input",
                                "host input names are 1-128 characters without control characters",
                            ));
                        }
                        self.input_names.insert(input.to_owned());
                        EvalKind::Input {
                            input: input.to_owned(),
                            key,
                        }
                    }
                    (None, Some(from)) => {
                        let from_ty = self.key_type(from);
                        let compatible = match (&from_ty, &key_ty) {
                            (Some(a), Some(b)) => {
                                a == b || (*a == PortType::Int && *b == PortType::Float)
                            }
                            _ => false,
                        };
                        if !compatible {
                            return Err(Self::evaluator_error(
                                p,
                                "from",
                                "the source key must have the destination key's type",
                            ));
                        }
                        EvalKind::Copy {
                            from: from.to_owned(),
                            key,
                        }
                    }
                    _ => {
                        return Err(GraphDiagnostic::new(
                            st_codes::EVALUATOR,
                            format!("/nodes/{}", p.id),
                            "set exactly one of input and from",
                        ));
                    }
                }
            }
            node::COMPUTE_EVALUATOR => self.compute(p)?,
            node::NATIVE_EVALUATOR => {
                let site = self.native(p)?;
                self.evaluator_names.insert(site.name.clone());
                EvalKind::Native(site)
            }
            other => {
                return Err(GraphDiagnostic::new(
                    codes::NODE_UNKNOWN_TYPE,
                    format!("/nodes/{}", p.id),
                    format!("{other:?} is not an evaluator type"),
                ));
            }
        };
        Ok(EvaluatorDef {
            id: p.id.to_owned(),
            kind,
        })
    }

    pub(super) fn compute(&self, p: &Params<'_>) -> Result<EvalKind, GraphDiagnostic> {
        let op = match p.str("op")? {
            "add" => ComputeOp::Add,
            "sub" => ComputeOp::Sub,
            "mul" => ComputeOp::Mul,
            "min" => ComputeOp::Min,
            "max" => ComputeOp::Max,
            "distance" => ComputeOp::Distance,
            "not" => ComputeOp::Not,
            "and" => ComputeOp::And,
            _ => ComputeOp::Or,
        };
        let a = p.str("a")?.to_owned();
        let b = p.json("b").and_then(Value::as_str).map(str::to_owned);
        let key = p.str("key")?.to_owned();
        let unknown = |name: &str| Self::evaluator_error(p, name, "unknown variable");
        let a_ty = self.key_type(&a).ok_or_else(|| unknown("a"))?;
        let out_ty = self.key_type(&key).ok_or_else(|| unknown("key"))?;
        let b_ty = match &b {
            Some(b) => Some(self.key_type(b).ok_or_else(|| unknown("b"))?),
            None => None,
        };
        let int_out = out_ty == PortType::Int;
        let mismatch = |message: &str| Self::evaluator_error(p, "op", message);
        match op {
            ComputeOp::Not => {
                if b.is_some() {
                    return Err(mismatch("not takes one operand"));
                }
                if a_ty != PortType::Bool || out_ty != PortType::Bool {
                    return Err(mismatch("not needs a bool operand and a bool destination"));
                }
            }
            ComputeOp::And | ComputeOp::Or => {
                if b_ty != Some(PortType::Bool)
                    || a_ty != PortType::Bool
                    || out_ty != PortType::Bool
                {
                    return Err(mismatch(
                        "and and or need two bool operands and a bool destination",
                    ));
                }
            }
            ComputeOp::Distance => {
                if a_ty != PortType::Vec3
                    || b_ty != Some(PortType::Vec3)
                    || out_ty != PortType::Float
                {
                    return Err(mismatch(
                        "distance needs two vec3 operands and a float destination",
                    ));
                }
            }
            ComputeOp::Add | ComputeOp::Sub | ComputeOp::Mul | ComputeOp::Min | ComputeOp::Max => {
                let both_numeric = numeric(&a_ty) && b_ty.as_ref().is_some_and(numeric);
                if !both_numeric || !numeric(&out_ty) {
                    return Err(mismatch(
                        "numeric ops need two int or float operands and a numeric destination",
                    ));
                }
                if int_out && (a_ty != PortType::Int || b_ty != Some(PortType::Int)) {
                    return Err(mismatch("an int destination needs two int operands"));
                }
            }
        }
        Ok(EvalKind::Compute {
            op,
            a,
            b,
            key,
            int_out,
        })
    }
}
