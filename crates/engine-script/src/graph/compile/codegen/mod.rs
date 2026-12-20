//! Code generation: register allocation, regions and the finished [`Program`].
use super::{Flow, G, R};
use crate::{
    codes::graph as gc,
    graph::{
        kind::{node, port},
        program::{EntryKey, FuncInfo, MAX_OPS, MAX_REGS, Op, Program, Reg, Region},
    },
    host::Signatures,
    value::{Value, ValueType},
};
use engine_graph::{GraphDiagnostic, PortDirection};
use std::collections::{BTreeMap, BTreeSet};

mod flow;
mod value;

enum Task {
    Chain(Option<usize>, u32),
    Place(u32),
    Emit(Op),
}

pub(super) struct Cg<'a> {
    g: &'a G,
    flow: &'a Flow,
    sigs: Option<&'a dyn Signatures>,
    pub(super) diags: Vec<GraphDiagnostic>,
    code: Vec<Op>,
    sites: Vec<u32>,
    consts: Vec<Value>,
    labels: Vec<Option<usize>>,
    flags: usize,
    hosts: BTreeSet<String>,
    func_ids: BTreeMap<String, u32>,
    // Per region.
    persist: BTreeMap<(usize, String), Reg>,
    next_reg: usize,
    temp_base: usize,
    temp_top: usize,
    max_regs: usize,
    memo: BTreeMap<usize, Reg>,
    cur_site: u32,
}

impl<'a> Cg<'a> {
    pub(super) fn new(g: &'a G, flow: &'a Flow, sigs: Option<&'a dyn Signatures>) -> Self {
        let func_ids = flow
            .funcs
            .keys()
            .enumerate()
            .map(|(i, name)| (name.clone(), i as u32))
            .collect();
        Self {
            g,
            flow,
            sigs,
            diags: Vec::new(),
            code: Vec::new(),
            sites: Vec::new(),
            consts: Vec::new(),
            labels: Vec::new(),
            flags: 0,
            hosts: BTreeSet::new(),
            func_ids,
            persist: BTreeMap::new(),
            next_reg: 0,
            temp_base: 0,
            temp_top: 0,
            max_regs: 0,
            memo: BTreeMap::new(),
            cur_site: 0,
        }
    }

    fn fail<T>(&mut self, code: &str, path: String, message: impl Into<String>) -> R<T> {
        self.diags.push(GraphDiagnostic::new(code, path, message));
        Err(())
    }

    fn push(&mut self, op: Op) -> R<()> {
        if self.code.len() >= MAX_OPS {
            return self.fail(
                gc::CODE_SIZE,
                String::new(),
                format!("the compiled script exceeds {MAX_OPS} ops"),
            );
        }
        self.code.push(op);
        self.sites.push(self.cur_site);
        Ok(())
    }

    fn label(&mut self) -> u32 {
        self.labels.push(None);
        (self.labels.len() - 1) as u32
    }
    fn place(&mut self, label: u32) {
        self.labels[label as usize] = Some(self.code.len());
    }
    fn konst(&mut self, value: Value) -> u32 {
        self.consts.push(value);
        (self.consts.len() - 1) as u32
    }

    fn temp(&mut self) -> R<Reg> {
        self.temps(1)
    }
    fn temps(&mut self, count: usize) -> R<Reg> {
        let reg = self.temp_top;
        self.temp_top += count;
        self.max_regs = self.max_regs.max(self.temp_top);
        if self.temp_top > MAX_REGS {
            return self.fail(
                gc::CODE_SIZE,
                String::new(),
                format!("a frame needs more than {MAX_REGS} registers"),
            );
        }
        Ok(reg as Reg)
    }
    fn alloc_persist(&mut self, node_idx: usize, port_name: &str) -> R<Reg> {
        let reg = self.next_reg;
        self.next_reg += 1;
        if self.next_reg > MAX_REGS {
            return self.fail(
                gc::CODE_SIZE,
                String::new(),
                format!("a frame needs more than {MAX_REGS} registers"),
            );
        }
        self.persist
            .insert((node_idx, port_name.to_owned()), reg as Reg);
        Ok(reg as Reg)
    }

    fn zero(&mut self, ty: ValueType) -> R<Reg> {
        let dst = self.temp()?;
        let k = self.konst(ty.default_value());
        self.push(Op::Const { dst, k })?;
        Ok(dst)
    }

    // --- program -------------------------------------------------------------------

    pub(super) fn generate(&mut self) -> Result<Program, ()> {
        self.check_calls()?;
        let g = self.g;
        let flow = self.flow;
        let mut functions: Vec<Option<FuncInfo>> = vec![None; flow.funcs.len()];
        for (name, &entry) in &flow.funcs {
            let (pc, n_regs) = self.compile_region(entry)?;
            let shape = flow.fsigs.get(&entry).cloned().unwrap_or_default();
            let params = shape
                .params
                .iter()
                .map(|(port_name, ty)| (self.persist_reg(entry, port_name), *ty))
                .collect();
            let index = self.func_ids[name] as usize;
            functions[index] = Some(FuncInfo {
                pc,
                n_regs,
                params,
                results: shape.results.iter().map(|(_, t)| *t).collect(),
            });
        }
        let mut entries: BTreeMap<EntryKey, Vec<Region>> = BTreeMap::new();
        let mut order: Vec<usize> = flow
            .members
            .keys()
            .copied()
            .filter(|e| g.n[*e].ty != node::FUNCTION_ENTRY)
            .collect();
        order.sort_by(|a, b| g.n[*a].id.cmp(&g.n[*b].id));
        let mut subscriptions = BTreeSet::new();
        for entry in order {
            let key = match g.n[entry].ty.as_str() {
                node::ON_START => EntryKey::Start,
                node::ON_UPDATE => EntryKey::Update,
                node::ON_STOP => EntryKey::Stop,
                _ => {
                    let event = g.n[entry].str("event").to_owned();
                    subscriptions.insert(event.clone());
                    EntryKey::Event(event)
                }
            };
            let (pc, n_regs) = self.compile_region(entry)?;
            let region = Region {
                pc,
                n_regs,
                dt: self.persist.get(&(entry, "dt".to_owned())).copied(),
                payload: self.persist.get(&(entry, "payload".to_owned())).copied(),
                source: self.persist.get(&(entry, "source".to_owned())).copied(),
            };
            entries.entry(key).or_default().push(region);
        }
        // Resolve labels to op indices.
        let labels = std::mem::take(&mut self.labels);
        let resolve = |l: u32| labels[l as usize].unwrap_or(0) as u32;
        for op in &mut self.code {
            match op {
                Op::Jump(l) => *l = resolve(*l),
                Op::JumpIfNot { to, .. } | Op::DoOnce { to, .. } => *to = resolve(*to),
                _ => {}
            }
        }
        Ok(Program {
            code: std::mem::take(&mut self.code),
            sites: std::mem::take(&mut self.sites),
            node_names: g.n.iter().map(|n| n.id.clone()).collect(),
            consts: std::mem::take(&mut self.consts),
            vars: g.vars.clone(),
            entries,
            functions: functions.into_iter().flatten().collect(),
            flags: self.flags,
            subscriptions: subscriptions.into_iter().collect(),
            host_functions: self.hosts.iter().cloned().collect(),
            resolved: self.sigs.is_some(),
        })
    }

    fn persist_reg(&self, node_idx: usize, port_name: &str) -> Reg {
        self.persist
            .get(&(node_idx, port_name.to_owned()))
            .copied()
            .unwrap_or(0)
    }

    /// Compiles one entry or function region; returns `(pc, frame size)`.
    fn compile_region(&mut self, entry: usize) -> R<(usize, usize)> {
        self.persist.clear();
        self.memo.clear();
        self.next_reg = 0;
        self.max_regs = 0;
        let members = self.flow.members.get(&entry).cloned().unwrap_or_default();
        // Persistent registers: entry outputs, loop state and call results.
        for &m in &members {
            let n = &self.g.n[m];
            let ty = n.ty.clone();
            let outs: Vec<String> = match ty.as_str() {
                node::ON_UPDATE => vec!["dt".to_owned()],
                node::ON_EVENT => vec!["payload".to_owned(), "source".to_owned()],
                node::FUNCTION_ENTRY | node::CALL_FUNCTION | node::CALL => n
                    .extras
                    .iter()
                    .filter(|p| p.direction == PortDirection::Out)
                    .map(|p| p.name.clone())
                    .collect(),
                node::FOR_RANGE => vec![port::INDEX.to_owned(), "$end".to_owned()],
                node::WHILE => vec!["$count".to_owned()],
                _ => Vec::new(),
            };
            for name in outs {
                self.alloc_persist(m, &name)?;
            }
        }
        self.temp_base = self.next_reg;
        self.temp_top = self.temp_base;
        self.max_regs = self.temp_base;

        let pc = self.code.len();
        let end = self.label();
        self.cur_site = entry as u32;
        let first = self.g.targets(entry, port::THEN).first().copied();
        let mut tasks = vec![
            Task::Emit(Op::End),
            Task::Place(end),
            Task::Chain(first, end),
        ];
        while let Some(task) = tasks.pop() {
            match task {
                Task::Place(label) => self.place(label),
                Task::Emit(op) => self.push(op)?,
                Task::Chain(None, k) => self.push(Op::Jump(k))?,
                Task::Chain(Some(i), k) => {
                    self.temp_top = self.temp_base;
                    self.memo.clear();
                    self.cur_site = i as u32;
                    self.emit_flow(i, k, &mut tasks)?;
                }
            }
        }
        Ok((pc, self.max_regs))
    }
}
