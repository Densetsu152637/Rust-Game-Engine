//! Flow nodes: statements, branches and loops.
use super::{Cg, R, Task};
use crate::{
    codes::graph as gc,
    graph::{
        kind::{node, port},
        program::{BinOp, Op, Reg},
    },
    value::Value,
};
use engine_graph::PortDirection;
use std::sync::Arc;

impl Cg<'_> {
    fn follow(&self, i: usize, port_name: &str, k: u32, tasks: &mut Vec<Task>) {
        tasks.push(Task::Chain(
            self.g.targets(i, port_name).first().copied(),
            k,
        ));
    }

    pub(super) fn emit_flow(&mut self, i: usize, k: u32, tasks: &mut Vec<Task>) -> R<()> {
        let ty = self.g.n[i].ty.clone();
        match ty.as_str() {
            node::RETURN => self.emit_return(i)?,
            node::BRANCH => {
                let cond = self.require(i, "condition")?;
                let otherwise = self.label();
                self.push(Op::JumpIfNot {
                    cond,
                    to: otherwise,
                })?;
                let t = self.g.targets(i, port::TRUE).first().copied();
                let f = self.g.targets(i, port::FALSE).first().copied();
                tasks.push(Task::Chain(f, k));
                tasks.push(Task::Place(otherwise));
                tasks.push(Task::Chain(t, k));
            }
            node::SEQUENCE => {
                let children: Vec<usize> = self.g.targets(i, port::THEN).to_vec();
                if children.is_empty() {
                    tasks.push(Task::Chain(None, k));
                } else {
                    let labels: Vec<u32> = (1..children.len()).map(|_| self.label()).collect();
                    for (index, &child) in children.iter().enumerate().rev() {
                        let next = labels.get(index).copied().unwrap_or(k);
                        tasks.push(Task::Chain(Some(child), next));
                        if index > 0 {
                            tasks.push(Task::Place(labels[index - 1]));
                        }
                    }
                }
            }
            node::DO_ONCE => {
                let flag = self.flags as u16;
                self.flags += 1;
                let skip = self.label();
                self.push(Op::DoOnce { flag, to: skip })?;
                tasks.push(Task::Chain(None, k));
                tasks.push(Task::Place(skip));
                self.follow(i, port::THEN, k, tasks);
            }
            node::GATE => self.emit_gate(i, k, tasks)?,
            node::FOR_RANGE => self.emit_for_range(i, k, tasks)?,
            node::WHILE => self.emit_while(i, k, tasks)?,
            _ => {
                self.emit_statement(i, &ty)?;
                self.follow(i, port::THEN, k, tasks);
            }
        }
        Ok(())
    }

    /// Emits a flow node that continues on its `then` port.
    fn emit_statement(&mut self, i: usize, ty: &str) -> R<()> {
        match ty {
            node::SET_VAR => {
                let name = self.g.n[i].str("variable").to_owned();
                let var = self.g.vars.iter().position(|v| v.name == name).unwrap_or(0) as u16;
                let src = self.require(i, "value")?;
                self.push(Op::SetVar { var, src })?;
            }
            node::LOG => {
                let src = self.require(i, "message")?;
                self.push(Op::Log { src })?;
            }
            node::EMIT_EVENT => {
                let target = self.input(i, "target")?;
                let payload = self.g.n[i]
                    .params
                    .get("payload")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null);
                let payload = self.konst(Value::json(payload));
                let event: Arc<str> = Arc::from(self.g.n[i].str("event"));
                self.push(Op::Emit {
                    event,
                    payload,
                    target,
                })?;
            }
            node::WAIT => {
                let secs = match self.input(i, "seconds")? {
                    Some(reg) => reg,
                    None => {
                        let dst = self.temp()?;
                        let value = Value::Float(self.g.n[i].float("seconds"));
                        let k = self.konst(value);
                        self.push(Op::Const { dst, k })?;
                        dst
                    }
                };
                self.push(Op::Wait { secs })?;
            }
            node::CALL_FUNCTION => {
                let name = self.g.n[i].str("function").to_owned();
                let func = self.func_ids[&name];
                let mut args = Vec::new();
                let ins: Vec<String> = self.g.n[i]
                    .extras
                    .iter()
                    .filter(|p| p.direction == PortDirection::In)
                    .map(|p| p.name.clone())
                    .collect();
                for port_name in ins {
                    args.push(self.input_or_zero(i, &port_name)?);
                }
                let rets: Vec<Reg> = self.g.n[i]
                    .extras
                    .iter()
                    .filter(|p| p.direction == PortDirection::Out)
                    .map(|p| self.persist_reg(i, &p.name))
                    .collect();
                self.push(Op::CallFn {
                    func,
                    args: args.into_boxed_slice(),
                    rets: rets.into_boxed_slice(),
                })?;
            }
            node::CALL => {
                let (args, returns) = self.host_args(i)?;
                let (function, cost) = self.host_target(i)?;
                let dst = returns.map(|_| self.persist_reg(i, port::RESULT));
                self.push(Op::Host {
                    function,
                    args,
                    dst,
                    cost,
                })?;
            }
            other => {
                return self.fail(
                    gc::UNREACHABLE,
                    format!("/nodes/{}", self.g.n[i].id),
                    format!("internal: {other} is not a flow node"),
                );
            }
        }
        Ok(())
    }

    fn emit_return(&mut self, i: usize) -> R<()> {
        let ins: Vec<String> = self.g.n[i]
            .extras
            .iter()
            .filter(|p| p.direction == PortDirection::In)
            .map(|p| p.name.clone())
            .collect();
        let mut srcs = Vec::new();
        for port_name in ins {
            srcs.push(self.input_or_zero(i, &port_name)?);
        }
        self.push(Op::Return {
            srcs: srcs.into_boxed_slice(),
        })
    }

    fn emit_gate(&mut self, i: usize, k: u32, tasks: &mut Vec<Task>) -> R<()> {
        let open = match self.input(i, "open")? {
            Some(reg) => reg,
            None => {
                let dst = self.temp()?;
                let value = Value::Bool(self.g.n[i].bool("open"));
                let kk = self.konst(value);
                self.push(Op::Const { dst, k: kk })?;
                dst
            }
        };
        let flag = self.flags as u16;
        self.flags += 1;
        let dst = self.temp()?;
        let latch = self.g.n[i].bool("latch");
        self.push(Op::Gate {
            flag,
            latch,
            open,
            dst,
        })?;
        let closed = self.label();
        self.push(Op::JumpIfNot {
            cond: dst,
            to: closed,
        })?;
        let then = self.g.targets(i, port::THEN).first().copied();
        let shut = self.g.targets(i, port::CLOSED).first().copied();
        tasks.push(Task::Chain(shut, k));
        tasks.push(Task::Place(closed));
        tasks.push(Task::Chain(then, k));
        Ok(())
    }

    fn emit_for_range(&mut self, i: usize, k: u32, tasks: &mut Vec<Task>) -> R<()> {
        let counter = self.persist_reg(i, port::INDEX);
        let end_reg = self.persist_reg(i, "$end");
        for (port_name, dst) in [("start", counter), ("end", end_reg)] {
            let src = match self.input(i, port_name)? {
                Some(reg) => reg,
                None => {
                    let tmp = self.temp()?;
                    let value = Value::Int(self.g.n[i].int(port_name));
                    let kk = self.konst(value);
                    self.push(Op::Const { dst: tmp, k: kk })?;
                    tmp
                }
            };
            self.push(Op::Move { dst, src })?;
        }
        let (check, done, next) = (self.label(), self.label(), self.label());
        self.place(check);
        let t = self.temp()?;
        self.push(Op::Bin {
            dst: t,
            op: BinOp::Lt,
            a: counter,
            b: end_reg,
        })?;
        self.push(Op::JumpIfNot { cond: t, to: done })?;
        let body = self.g.targets(i, port::BODY).first().copied();
        let completed = self.g.targets(i, port::COMPLETED).first().copied();
        tasks.push(Task::Chain(completed, k));
        tasks.push(Task::Place(done));
        tasks.push(Task::Emit(Op::Jump(check)));
        tasks.push(Task::Emit(Op::Inc { reg: counter }));
        tasks.push(Task::Place(next));
        tasks.push(Task::Chain(body, next));
        Ok(())
    }

    fn emit_while(&mut self, i: usize, k: u32, tasks: &mut Vec<Task>) -> R<()> {
        let counter = self.persist_reg(i, "$count");
        let dst = counter;
        let kk = self.konst(Value::Int(0));
        self.push(Op::Const { dst, k: kk })?;
        let (check, done, back) = (self.label(), self.label(), self.label());
        self.place(check);
        let cond = self.require(i, "condition")?;
        self.push(Op::JumpIfNot { cond, to: done })?;
        self.push(Op::Inc { reg: counter })?;
        self.push(Op::LoopLimit {
            reg: counter,
            max: self.g.n[i].int("max_iterations").clamp(1, 10_000) as u32,
        })?;
        let body = self.g.targets(i, port::BODY).first().copied();
        let completed = self.g.targets(i, port::COMPLETED).first().copied();
        tasks.push(Task::Chain(completed, k));
        tasks.push(Task::Place(done));
        tasks.push(Task::Emit(Op::Jump(check)));
        tasks.push(Task::Place(back));
        tasks.push(Task::Chain(body, back));
        Ok(())
    }
}
