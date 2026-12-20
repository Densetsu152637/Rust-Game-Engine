//! Value nodes, input conversion and host calls.
use super::{Cg, R};
use crate::{
    codes::{self, graph as gc},
    graph::{
        compile::{data_inputs, typed_ports},
        kind::{node, port},
        program::{BinOp, Op, Reg, UnOp},
    },
    host::{FnId, FnSig},
    value::{Value, ValueType},
};
use engine_graph::{GraphDiagnostic, PortDirection};

impl Cg<'_> {
    // --- types ---------------------------------------------------------------------

    fn param_type(&self, i: usize) -> Option<ValueType> {
        ValueType::parse(self.g.n[i].str("type"))
    }

    fn out_type(&self, i: usize, port_name: &str) -> Option<ValueType> {
        let n = &self.g.n[i];
        match n.ty.as_str() {
            node::ON_UPDATE => Some(ValueType::Float),
            node::ON_EVENT => match port_name {
                "payload" => Some(ValueType::Json),
                _ => Some(ValueType::Entity),
            },
            node::FOR_RANGE => Some(ValueType::Int),
            node::GET_VAR => self.g.var_type(n.str("variable")),
            node::SELF => Some(ValueType::Entity),
            node::CONST
            | node::ADD
            | node::SUB
            | node::MUL
            | node::DIV
            | node::MIN
            | node::MAX
            | node::ABS
            | node::NEG
            | node::JSON_TO => self.param_type(i),
            node::TO_FLOAT | node::VEC3_BREAK | node::VEC3_DOT | node::VEC3_LENGTH => {
                Some(ValueType::Float)
            }
            node::COMPARE | node::AND | node::OR | node::NOT => Some(ValueType::Bool),
            node::VEC3_MAKE | node::VEC3_ADD | node::VEC3_SUB | node::VEC3_SCALE => {
                Some(ValueType::Vec3)
            }
            node::CONCAT => Some(ValueType::Str),
            node::TO_JSON => Some(ValueType::Json),
            // function_entry parameters, call and call_function results.
            _ => n
                .port(port_name)
                .and_then(|p| ValueType::from_port_type(&p.ty)),
        }
    }

    fn in_type(&self, i: usize, port_name: &str) -> Option<ValueType> {
        let n = &self.g.n[i];
        match (n.ty.as_str(), port_name) {
            (
                node::ADD
                | node::SUB
                | node::MUL
                | node::DIV
                | node::MIN
                | node::MAX
                | node::ABS
                | node::NEG
                | node::COMPARE
                | node::TO_JSON,
                _,
            ) => self.param_type(i),
            (node::SET_VAR, "value") => self.g.var_type(n.str("variable")),
            _ => n
                .port(port_name)
                .and_then(|p| ValueType::from_port_type(&p.ty)),
        }
    }

    fn reg_of(&mut self, p: usize, port_name: &str) -> R<Reg> {
        if self.g.is_pure(p) {
            let base = self.memo.get(&p).copied();
            let offset = match (self.g.n[p].ty.as_str(), port_name) {
                (node::VEC3_BREAK, "y") => 1,
                (node::VEC3_BREAK, "z") => 2,
                _ => 0,
            };
            match base {
                Some(base) => Ok(base + offset),
                None => self.fail(
                    gc::VALUE_UNAVAILABLE,
                    format!("/nodes/{}", self.g.n[p].id),
                    "internal: a value node was not evaluated",
                ),
            }
        } else {
            match self.persist.get(&(p, port_name.to_owned())) {
                Some(reg) => Ok(*reg),
                None => self.fail(
                    gc::VALUE_UNAVAILABLE,
                    format!("/nodes/{}/ports/{port_name}", self.g.n[p].id),
                    "internal: an output has no register in this frame",
                ),
            }
        }
    }

    /// Evaluates the value node `root` and everything it reads, children first.
    fn eval(&mut self, root: usize) -> R<()> {
        let mut stack = vec![(root, false)];
        while let Some((i, expanded)) = stack.pop() {
            if self.memo.contains_key(&i) || !self.g.is_pure(i) {
                continue;
            }
            if !expanded {
                stack.push((i, true));
                for (_, p, _) in data_inputs(self.g, i) {
                    stack.push((p, false));
                }
            } else {
                self.emit_pure(i)?;
            }
        }
        Ok(())
    }

    /// The register holding the value feeding `i.port`, converted to the port's
    /// type; `None` when nothing is connected.
    pub(super) fn input(&mut self, i: usize, port_name: &str) -> R<Option<Reg>> {
        let Some((p, pp)) = self.g.producer(i, port_name) else {
            return Ok(None);
        };
        let pp = pp.to_owned();
        self.eval(p)?;
        let reg = self.reg_of(p, &pp)?;
        let actual = self.out_type(p, &pp);
        let expected = self.in_type(i, port_name);
        match (actual, expected) {
            (Some(a), Some(e)) if a == e => Ok(Some(reg)),
            (Some(ValueType::Int), Some(ValueType::Float)) => {
                let dst = self.temp()?;
                self.push(Op::Un {
                    dst,
                    op: UnOp::ToFloat,
                    a: reg,
                })?;
                Ok(Some(dst))
            }
            (Some(a), Some(e)) => self.fail(
                gc::TYPE_MISMATCH,
                format!("/nodes/{}/ports/{port_name}", self.g.n[i].id),
                format!("{} cannot feed {}", a.name(), e.name()),
            ),
            _ => Ok(Some(reg)),
        }
    }

    pub(super) fn require(&mut self, i: usize, port_name: &str) -> R<Reg> {
        match self.input(i, port_name)? {
            Some(reg) => Ok(reg),
            None => self.fail(
                gc::VALUE_UNAVAILABLE,
                format!("/nodes/{}/ports/{port_name}", self.g.n[i].id),
                "a required input is not connected",
            ),
        }
    }

    /// An input, or the zero value of the port's type when unconnected.
    pub(super) fn input_or_zero(&mut self, i: usize, port_name: &str) -> R<Reg> {
        match self.input(i, port_name)? {
            Some(reg) => Ok(reg),
            None => {
                let ty = self.in_type(i, port_name).unwrap_or(ValueType::Int);
                self.zero(ty)
            }
        }
    }

    fn emit_pure(&mut self, i: usize) -> R<()> {
        self.cur_site = i as u32;
        let n = &self.g.n[i];
        let ty = n.ty.clone();
        let bin = |op| Some(op);
        let op2 = match ty.as_str() {
            node::ADD => bin(BinOp::Add),
            node::SUB => bin(BinOp::Sub),
            node::MUL => bin(BinOp::Mul),
            node::DIV => bin(BinOp::Div),
            node::MIN => bin(BinOp::Min),
            node::MAX => bin(BinOp::Max),
            node::AND => bin(BinOp::And),
            node::OR => bin(BinOp::Or),
            node::CONCAT => bin(BinOp::Concat),
            node::VEC3_ADD => bin(BinOp::V3Add),
            node::VEC3_SUB => bin(BinOp::V3Sub),
            node::VEC3_DOT => bin(BinOp::V3Dot),
            _ => None,
        };
        let dst;
        if let Some(op) = op2 {
            let a = self.require(i, "a")?;
            let b = self.require(i, "b")?;
            dst = self.temp()?;
            self.push(Op::Bin { dst, op, a, b })?;
        } else {
            dst = self.emit_value(i, &ty)?;
        }
        self.memo.insert(i, dst);
        Ok(())
    }

    /// Emits a value node other than a plain binary operator; returns its register.
    fn emit_value(&mut self, i: usize, ty: &str) -> R<Reg> {
        let dst;
        match ty {
            node::GET_VAR => {
                dst = self.temp()?;
                let name = self.g.n[i].str("variable").to_owned();
                let var = self.g.vars.iter().position(|v| v.name == name).unwrap_or(0) as u16;
                self.push(Op::GetVar { dst, var })?;
            }
            node::SELF => {
                dst = self.temp()?;
                self.push(Op::SelfEntity { dst })?;
            }
            node::CONST => {
                dst = self.temp()?;
                let ty = self.param_type(i).unwrap_or(ValueType::Float);
                let raw = self.g.n[i].params.get("value").cloned().unwrap_or_default();
                let value = Value::from_json(ty, &raw).unwrap_or_else(|| ty.default_value());
                let k = self.konst(value);
                self.push(Op::Const { dst, k })?;
            }
            node::ABS | node::NEG | node::TO_FLOAT | node::NOT | node::VEC3_LENGTH => {
                let port_name = if ty == node::VEC3_LENGTH { "v" } else { "a" };
                let a = self.require(i, port_name)?;
                dst = self.temp()?;
                let op = match ty {
                    node::ABS => UnOp::Abs,
                    node::NEG => UnOp::Neg,
                    node::TO_FLOAT => UnOp::ToFloat,
                    node::NOT => UnOp::Not,
                    _ => UnOp::V3Length,
                };
                self.push(Op::Un { dst, op, a })?;
            }
            node::COMPARE => dst = self.emit_compare(i)?,
            node::VEC3_MAKE => {
                let x = self.input_or_zero(i, "x")?;
                let y = self.input_or_zero(i, "y")?;
                let z = self.input_or_zero(i, "z")?;
                dst = self.temp()?;
                self.push(Op::Vec3Make { dst, x, y, z })?;
            }
            node::VEC3_BREAK => {
                let src = self.require(i, "v")?;
                dst = self.temps(3)?;
                self.push(Op::Vec3Break { dst, src })?;
            }
            node::VEC3_SCALE => {
                let a = self.require(i, "v")?;
                let b = self.require(i, "s")?;
                dst = self.temp()?;
                self.push(Op::Bin {
                    dst,
                    op: BinOp::V3Scale,
                    a,
                    b,
                })?;
            }
            node::TO_JSON => {
                let src = self.require(i, "value")?;
                dst = self.temp()?;
                self.push(Op::ToJson { dst, src })?;
            }
            node::JSON_TO => {
                let src = self.require(i, "value")?;
                dst = self.temp()?;
                let ty = self.param_type(i).unwrap_or(ValueType::Float);
                self.push(Op::JsonTo { dst, src, ty })?;
            }
            node::CALL => {
                let (args, _) = self.host_args(i)?;
                dst = self.temp()?;
                let (function, cost) = self.host_target(i)?;
                self.push(Op::Host {
                    function,
                    args,
                    dst: Some(dst),
                    cost,
                })?;
            }
            other => {
                return self.fail(
                    gc::VALUE_UNAVAILABLE,
                    format!("/nodes/{}", self.g.n[i].id),
                    format!("internal: {other} is not a value node"),
                );
            }
        }
        Ok(dst)
    }

    /// Emits a `compare` node, rejecting orderings its value type does not have.
    fn emit_compare(&mut self, i: usize) -> R<Reg> {
        let kind = self.param_type(i).unwrap_or(ValueType::Float);
        let name = self.g.n[i].str("op").to_owned();
        let op = match name.as_str() {
            "eq" => BinOp::Eq,
            "ne" => BinOp::Ne,
            "lt" => BinOp::Lt,
            "le" => BinOp::Le,
            "gt" => BinOp::Gt,
            _ => BinOp::Ge,
        };
        if !matches!(op, BinOp::Eq | BinOp::Ne)
            && !matches!(kind, ValueType::Int | ValueType::Float | ValueType::Str)
        {
            return self.fail(
                gc::TYPE_MISMATCH,
                format!("/nodes/{}/params/op", self.g.n[i].id),
                format!("{} values can only be compared with eq and ne", kind.name()),
            );
        }
        let a = self.require(i, "a")?;
        let b = self.require(i, "b")?;
        let dst = self.temp()?;
        self.push(Op::Bin { dst, op, a, b })?;
        Ok(dst)
    }

    // --- host calls ----------------------------------------------------------------

    /// The signature a `call` node is compiled against: the registered one, or one
    /// synthesized from the node's own ports when compiling without signatures.
    fn call_sig(&mut self, i: usize) -> R<(FnId, FnSig)> {
        let name = self.g.n[i].str("function").to_owned();
        let path = format!("/nodes/{}", self.g.n[i].id);
        match self.sigs {
            Some(sigs) => match sigs.lookup(&name) {
                Some((id, sig)) => Ok((id, sig.clone())),
                None => self.fail(
                    codes::CALL_UNKNOWN,
                    format!("{path}/params/function"),
                    format!("no host function {name:?} is declared"),
                ),
            },
            None => {
                let params: Vec<(String, ValueType)> =
                    typed_ports(&self.g.n[i].extras, PortDirection::In).unwrap_or_default();
                let returns = self.g.n[i]
                    .port(port::RESULT)
                    .and_then(|p| ValueType::from_port_type(&p.ty));
                let params: Vec<(&str, ValueType)> =
                    params.iter().map(|(n, t)| (n.as_str(), *t)).collect();
                Ok((FnId(u32::MAX), FnSig::new(&params, returns)))
            }
        }
    }

    pub(super) fn host_target(&mut self, i: usize) -> R<(FnId, u32)> {
        let (id, sig) = self.call_sig(i)?;
        let name = self.g.n[i].str("function").to_owned();
        self.hosts.insert(name);
        Ok((id, sig.cost))
    }

    pub(super) fn host_args(&mut self, i: usize) -> R<(Box<[Reg]>, Option<ValueType>)> {
        let (_, sig) = self.call_sig(i)?;
        let mut args = Vec::with_capacity(sig.params.len());
        for param in &sig.params {
            let reg = match self.input(i, &param.name)? {
                Some(reg) => reg,
                None => self.zero(param.ty)?,
            };
            args.push(reg);
        }
        Ok((args.into_boxed_slice(), sig.returns))
    }

    /// Checks every `call` node against its signature (needs signatures).
    pub(super) fn check_calls(&mut self) -> R<()> {
        let Some(sigs) = self.sigs else {
            return Ok(());
        };
        let mut failed = false;
        for i in 0..self.g.n.len() {
            if self.g.n[i].ty != node::CALL {
                continue;
            }
            let name = self.g.n[i].str("function").to_owned();
            let path = format!("/nodes/{}", self.g.n[i].id);
            let Some((_, sig)) = sigs.lookup(&name) else {
                self.diags.push(GraphDiagnostic::new(
                    codes::CALL_UNKNOWN,
                    format!("{path}/params/function"),
                    format!("no host function {name:?} is declared"),
                ));
                failed = true;
                continue;
            };
            let mut expected: Vec<(String, PortDirection, ValueType)> = sig
                .params
                .iter()
                .map(|p| (p.name.clone(), PortDirection::In, p.ty))
                .collect();
            if let Some(ret) = sig.returns {
                expected.push((port::RESULT.to_owned(), PortDirection::Out, ret));
            }
            let mut actual: Vec<(String, PortDirection, Option<ValueType>)> = self.g.n[i]
                .extras
                .iter()
                .map(|p| {
                    (
                        p.name.clone(),
                        p.direction,
                        ValueType::from_port_type(&p.ty),
                    )
                })
                .collect();
            let mut want: Vec<(String, PortDirection, Option<ValueType>)> = expected
                .into_iter()
                .map(|(n, d, t)| (n, d, Some(t)))
                .collect();
            actual.sort();
            want.sort();
            let mut problem = None;
            if actual != want {
                problem = Some(format!(
                    "extra ports must match {name}: parameters as in ports, the return value as out port `result`"
                ));
            } else if sig.pure && self.g.flow_call[i] {
                problem = Some(format!("{name} is pure: it takes no flow edges"));
            } else if !sig.pure && !self.g.flow_call[i] {
                problem = Some(format!(
                    "{name} has side effects or is not pure: connect it to the flow"
                ));
            }
            if let Some(message) = problem {
                self.diags
                    .push(GraphDiagnostic::new(codes::CALL_PORTS, path, message));
                failed = true;
            }
        }
        if failed { Err(()) } else { Ok(()) }
    }
}
