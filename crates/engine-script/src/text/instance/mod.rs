//! Text instance execution and its safe, synchronous host bridge.

use super::{TextProgram, engine};
use crate::{
    Budget, Fault, FnId, FnSig, InstanceDebug, ScriptError, ScriptHost, ScriptInstance, Site, Trap,
    Trigger, Value, codes,
};
use bridge::install_host_functions;
use convert::{dynamic_size, json_to_dynamic};
use rhai::{CallFnOptions, Dynamic, Engine, EvalAltResult, Map, Position, Scope};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};

mod bridge;
mod convert;

/// A named host function available to a text program. `FnId` is valid for the
/// registry whose signatures constructed these bindings.
#[derive(Clone)]
pub struct HostBinding {
    pub name: String,
    pub id: FnId,
    pub sig: FnSig,
}

#[derive(Clone)]
struct Timer {
    id: u32,
    remaining: f64,
    function: String,
}

enum Request {
    Call {
        binding: HostBinding,
        args: Vec<Value>,
        reply: SyncSender<Result<Value, Trap>>,
    },
    After {
        delay: f64,
        function: String,
        reply: SyncSender<Result<(), Trap>>,
    },
    Log {
        message: String,
        reply: SyncSender<Result<(), Trap>>,
    },
}

/// One persistent text script. A scoped worker exists only during `handle`;
/// neither channels nor a borrowed host survive a call.
pub struct TextInstance {
    program: Arc<TextProgram>,
    bindings: Vec<HostBinding>,
    scope: Scope<'static>,
    state: Dynamic,
    timers: Vec<Timer>,
    next_timer: u32,
}

impl TextInstance {
    pub fn new(program: Arc<TextProgram>, bindings: Vec<HostBinding>) -> Result<Self, ScriptError> {
        for binding in &bindings {
            binding
                .sig
                .validate()
                .map_err(|reason| ScriptError::new(codes::FUNCTION_INVALID, reason))?;
            if !crate::valid_function_name(&binding.name) {
                return Err(ScriptError::new(
                    codes::FUNCTION_INVALID,
                    "invalid host function name",
                ));
            }
        }
        Ok(Self {
            program,
            bindings,
            scope: Scope::new(),
            state: Dynamic::from(Map::new()),
            timers: Vec::new(),
            next_timer: 1,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn run_handlers(
        &mut self,
        trigger: &Trigger<'_>,
        sender: SyncSender<Request>,
        ops: Arc<AtomicU64>,
        host_cost: Arc<AtomicU64>,
        timer_count: Arc<AtomicU64>,
        fuel: u64,
        max_call_depth: u16,
        trap: Arc<Mutex<Option<Trap>>>,
    ) -> Result<(), Fault> {
        let (engine, progress_base) =
            self.handler_engine(&sender, &ops, host_cost, fuel, max_call_depth, &trap);
        let call = |instance: &mut Self, name: &str, args: Vec<Dynamic>| -> Result<(), Fault> {
            if !instance.program.has_handler(name, args.len()) {
                return Ok(());
            }
            progress_base.store(ops.load(Ordering::SeqCst), Ordering::SeqCst);
            let options = CallFnOptions::new()
                .bind_this_ptr(&mut instance.state)
                .eval_ast(false);
            let result = engine.call_fn_with_options::<Dynamic>(
                options,
                &mut instance.scope,
                &instance.program.ast,
                name,
                args,
            );
            match result {
                Ok(_) => Ok(()),
                Err(error) => Err(Fault {
                    trap: trap
                        .lock()
                        .ok()
                        .and_then(|mut slot| slot.take())
                        .unwrap_or_else(|| map_error(&error)),
                    site: site(error.position()),
                }),
            }
        };
        match trigger {
            Trigger::Start => call(self, "on_start", vec![])?,
            Trigger::Update { dt } => {
                let dt = f64::from(*dt);
                if !dt.is_finite() || dt < 0.0 {
                    return Err(Fault {
                        trap: Trap::NonFinite,
                        site: None,
                    });
                }
                let due = self.take_due_timers(dt);
                timer_count.store(self.timers.len() as u64, Ordering::SeqCst);
                for function in due {
                    call(self, &function, vec![])?;
                }
                call(self, "on_update", vec![Dynamic::from(dt)])?;
            }
            Trigger::Event {
                name,
                payload,
                source,
            } => {
                if self
                    .program
                    .subscriptions()
                    .binary_search_by(|event| event.as_str().cmp(name))
                    .is_ok()
                {
                    let payload = json_to_dynamic(payload, 0, &mut 0)
                        .map_err(|trap| Fault { trap, site: None })?;
                    let source = source.map_or(Dynamic::UNIT, Dynamic::from);
                    call(
                        self,
                        "on_event",
                        vec![Dynamic::from((*name).to_owned()), payload, source],
                    )?;
                }
            }
            Trigger::Timer { id } => {
                if let Some(timer) = self.timers.iter().find(|timer| timer.id == *id).cloned() {
                    call(self, &timer.function, vec![])?;
                }
            }
            Trigger::Stop => call(self, "on_stop", vec![])?,
        }
        Ok(())
    }

    /// The engine for one handler call: the budget's fuel and call depth, the host
    /// bridge, and a progress callback publishing operations to `ops` on top of the
    /// returned progress base.
    fn handler_engine(
        &self,
        sender: &SyncSender<Request>,
        ops: &Arc<AtomicU64>,
        host_cost: Arc<AtomicU64>,
        fuel: u64,
        max_call_depth: u16,
        trap: &Arc<Mutex<Option<Trap>>>,
    ) -> (Engine, Arc<AtomicU64>) {
        let mut engine = engine();
        engine.set_max_call_levels(usize::from(max_call_depth));
        engine.set_max_operations(fuel);
        let progress_base = Arc::new(AtomicU64::new(0));
        let base_for_callback = Arc::clone(&progress_base);
        let ops_for_callback = Arc::clone(ops);
        engine.on_progress(move |count| {
            let total = base_for_callback
                .load(Ordering::SeqCst)
                .saturating_add(count);
            ops_for_callback.store(total, Ordering::SeqCst);
            (total.saturating_add(host_cost.load(Ordering::SeqCst)) > fuel)
                .then(|| Dynamic::from("script fuel exhausted"))
        });
        install_host_functions(&mut engine, &self.bindings, sender, trap);
        (engine, progress_base)
    }

    /// Advances every timer by `dt`; removes and returns the functions of those due.
    fn take_due_timers(&mut self, dt: f64) -> Vec<String> {
        let mut due = Vec::new();
        self.timers.retain_mut(|timer| {
            timer.remaining -= dt;
            if timer.remaining <= 0.0 {
                due.push(timer.function.clone());
                false
            } else {
                true
            }
        });
        due
    }

    /// Runs one trigger, then enforces the persistent state budget. State that is
    /// too large or nested deeper than the bridge walks is discarded here, on the
    /// worker thread, so the deep structure is never dropped on the host's stack.
    #[allow(clippy::too_many_arguments)]
    fn run(
        &mut self,
        trigger: &Trigger<'_>,
        sender: SyncSender<Request>,
        ops: Arc<AtomicU64>,
        host_cost: Arc<AtomicU64>,
        timer_count: Arc<AtomicU64>,
        fuel: u64,
        max_state_bytes: usize,
        max_call_depth: u16,
        trap: Arc<Mutex<Option<Trap>>>,
    ) -> Result<(), Fault> {
        let result = self.run_handlers(
            trigger,
            sender,
            ops,
            host_cost,
            timer_count,
            fuel,
            max_call_depth,
            trap,
        );
        let too_big =
            dynamic_size(&self.state, 0, &mut 0).map_or(true, |size| size > max_state_bytes);
        if too_big {
            self.state = Dynamic::from(Map::new());
        }
        match result {
            Ok(()) if too_big => Err(Fault {
                trap: Trap::Memory,
                site: None,
            }),
            other => other,
        }
    }

    /// Starts the timers a successful handler call scheduled.
    fn add_timers(&mut self, pending: Vec<(f64, String)>) {
        for (delay, function) in pending {
            self.timers.push(Timer {
                id: self.next_timer,
                remaining: delay,
                function,
            });
            self.next_timer = self.next_timer.wrapping_add(1);
        }
    }
}

impl ScriptInstance for TextInstance {
    fn handle(
        &mut self,
        trigger: &Trigger<'_>,
        host: &mut dyn ScriptHost,
        budget: &mut Budget,
    ) -> Result<(), Fault> {
        if budget.fuel == 0 {
            return Err(Fault {
                trap: Trap::Fuel,
                site: None,
            });
        }
        let (sender, receiver) = mpsc::sync_channel(0);
        let ops = Arc::new(AtomicU64::new(0));
        let host_cost = Arc::new(AtomicU64::new(0));
        let timer_count = Arc::new(AtomicU64::new(self.timers.len() as u64));
        let trapped = Arc::new(Mutex::new(None));
        let fuel = budget.fuel;
        let max_state_bytes = budget.max_state_bytes;
        let max_call_depth = budget.max_call_depth;
        let mut pending = Vec::new();
        let program = Arc::clone(&self.program);
        let result = thread::scope(|scope| {
            let ops_worker = Arc::clone(&ops);
            let cost_worker = Arc::clone(&host_cost);
            let count_worker = Arc::clone(&timer_count);
            let trap_worker = Arc::clone(&trapped);
            let instance = &mut *self;
            let worker = thread::Builder::new()
                .stack_size(super::WORKER_STACK_BYTES)
                .spawn_scoped(scope, move || {
                    instance.run(
                        trigger,
                        sender,
                        ops_worker,
                        cost_worker,
                        count_worker,
                        fuel,
                        max_state_bytes,
                        max_call_depth,
                        trap_worker,
                    )
                })
                .map_err(|e| Fault {
                    trap: Trap::host(codes::HOST_FAILED, format!("text worker: {e}")),
                    site: None,
                })?;
            Server {
                host: &mut *host,
                budget: &mut *budget,
                program: &program,
                ops: &ops,
                host_cost: &host_cost,
                timer_count: &timer_count,
                pending: &mut pending,
            }
            .serve(&receiver)?;
            worker.join().map_err(|_| Fault {
                trap: Trap::host(codes::HOST_FAILED, "text worker panicked"),
                site: None,
            })?
        });
        if result.is_ok() {
            self.add_timers(pending);
        }
        result
    }

    fn subscriptions(&self) -> &[String] {
        self.program.subscriptions()
    }

    fn debug(&self) -> InstanceDebug {
        InstanceDebug {
            state_bytes: dynamic_size(&self.state, 0, &mut 0).unwrap_or(usize::MAX),
            pending: self.timers.len(),
            variables: Vec::new(),
        }
    }
}

/// The handling thread's side of one call: answers the worker's requests in order.
struct Server<'a> {
    host: &'a mut dyn ScriptHost,
    budget: &'a mut Budget,
    program: &'a TextProgram,
    ops: &'a AtomicU64,
    host_cost: &'a AtomicU64,
    timer_count: &'a AtomicU64,
    pending: &'a mut Vec<(f64, String)>,
}

impl Server<'_> {
    /// Answers requests until the worker drops its sender, then charges the
    /// operations counted after the last one.
    fn serve(&mut self, receiver: &Receiver<Request>) -> Result<(), Fault> {
        let mut counted_ops = 0;
        while let Ok(request) = receiver.recv() {
            let current = self.ops.load(Ordering::SeqCst);
            let charge = self.budget.charge(current.saturating_sub(counted_ops));
            counted_ops = current;
            match request {
                Request::Call {
                    binding,
                    args,
                    reply,
                } => {
                    let answer = charge
                        .and_then(|_| self.budget.charge(u64::from(binding.sig.cost)))
                        .and_then(|_| self.host.call(binding.id, &args));
                    self.host_cost
                        .fetch_add(u64::from(binding.sig.cost), Ordering::SeqCst);
                    let _ = reply.send(answer);
                }
                Request::After {
                    delay,
                    function,
                    reply,
                } => {
                    let answer = charge.and_then(|_| self.schedule(delay, function));
                    let _ = reply.send(answer);
                }
                Request::Log { message, reply } => {
                    let answer = charge.and_then(|_| self.budget.charge(1));
                    if answer.is_ok() {
                        self.host.log(&message);
                    }
                    self.host_cost.fetch_add(1, Ordering::SeqCst);
                    let _ = reply.send(answer);
                }
            }
        }
        self.budget
            .charge(self.ops.load(Ordering::SeqCst).saturating_sub(counted_ops))
            .map_err(|trap| Fault { trap, site: None })
    }

    /// Validates one `engine::after` request and queues it as pending.
    fn schedule(&mut self, delay: f64, function: String) -> Result<(), Trap> {
        if !(0.0..=3600.0).contains(&delay) || !delay.is_finite() {
            return Err(Trap::host(codes::HOST_ARGUMENT, "invalid timer delay"));
        }
        if !self.program.has_handler(&function, 0) {
            return Err(Trap::host(
                codes::TEXT_HANDLER,
                "timer function is missing or takes arguments",
            ));
        }
        if self.pending.len() + self.timer_count.load(Ordering::SeqCst) as usize
            >= usize::from(self.budget.max_pending)
        {
            return Err(Trap::Memory);
        }
        self.pending.push((delay, function));
        Ok(())
    }
}

fn site(position: Position) -> Option<Site> {
    Some(Site::Pos {
        line: position.line()? as u32,
        col: position.position().unwrap_or(1) as u32,
    })
}

fn map_error(error: &EvalAltResult) -> Trap {
    match error {
        EvalAltResult::ErrorTooManyOperations(..) => Trap::Fuel,
        EvalAltResult::ErrorTerminated(..) => Trap::Fuel,
        EvalAltResult::ErrorStackOverflow(..) => Trap::CallDepth,
        // Rhai's own size and scope limits are the memory limits of the text backend.
        EvalAltResult::ErrorDataTooLarge(..)
        | EvalAltResult::ErrorTooManyVariables(..)
        | EvalAltResult::ErrorTooManyModules(..) => Trap::Memory,
        _ => Trap::host(codes::HOST_FAILED, error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::convert::dynamic_to_json;
    use super::*;
    use crate::{FnSig, ValueType};

    struct Recorder {
        calls: usize,
        fail: bool,
        logs: Vec<String>,
    }

    impl ScriptHost for Recorder {
        fn call(&mut self, _function: FnId, _args: &[Value]) -> Result<Value, Trap> {
            self.calls += 1;
            if self.fail {
                Err(Trap::host(codes::HOST_FAILED, "recorder rejected call"))
            } else {
                Ok(Value::Unit)
            }
        }

        fn emit(
            &mut self,
            _name: &str,
            _payload: Value,
            _target: Option<crate::EntityRef>,
        ) -> Result<(), Trap> {
            Ok(())
        }

        fn log(&mut self, message: &str) {
            self.logs.push(message.to_owned());
        }

        fn subject(&self) -> crate::EntityRef {
            crate::EntityRef(1)
        }
    }

    #[test]
    fn json_boundary_counts_nodes_across_siblings() {
        let document =
            serde_json::Value::Array((0..512).map(|_| serde_json::Value::Bool(true)).collect());
        assert!(matches!(
            json_to_dynamic(&document, 0, &mut 0),
            Err(Trap::Memory)
        ));
        let value = Dynamic::from_array(vec![Dynamic::from(true); 512]);
        assert_eq!(dynamic_to_json(&value, 0, &mut 0), Err(Trap::Memory));
    }

    #[test]
    fn host_failure_releases_scoped_bridge() {
        let program =
            Arc::new(TextProgram::compile(b"fn on_start() { game::fail(true); }").unwrap());
        let bindings = vec![HostBinding {
            name: "game.fail".to_owned(),
            id: FnId(0),
            sig: FnSig::new(&[("value", ValueType::Bool)], None),
        }];
        let mut instance = TextInstance::new(program, bindings).unwrap();
        let mut host = Recorder {
            calls: 0,
            fail: true,
            logs: vec![],
        };
        let fault = instance
            .handle(&Trigger::Start, &mut host, &mut Budget::default())
            .unwrap_err();
        assert_eq!(fault.code(), codes::HOST_FAILED);
        assert_eq!(host.calls, 1);
    }

    #[test]
    fn fuel_is_cumulative_across_timer_and_update_handlers() {
        let source = br#"
            fn on_start() { this.count = 0; engine::after(0.0, "fire"); }
            fn fire() { for n in 0..70 { this.count += 1; } }
            fn on_update(dt) { for n in 0..70 { this.count += 1; } }
        "#;
        let program = Arc::new(TextProgram::compile(source).unwrap());
        let mut instance = TextInstance::new(program, vec![]).unwrap();
        let mut host = Recorder {
            calls: 0,
            fail: false,
            logs: vec![],
        };
        instance
            .handle(&Trigger::Start, &mut host, &mut Budget::default())
            .unwrap();
        let mut budget = Budget::with_fuel(300);
        let fault = instance
            .handle(&Trigger::Update { dt: 0.1 }, &mut host, &mut budget)
            .unwrap_err();
        assert_eq!(fault.code(), codes::FUEL_EXHAUSTED, "{fault}");
    }

    #[test]
    fn due_timers_release_capacity_before_callbacks_schedule_more() {
        let source = br#"
            fn on_start() {
                for n in 0..63 { engine::after(0.0, "noop"); }
                engine::after(0.0, "replace");
            }
            fn noop() {}
            fn replace() { engine::after(1.0, "noop"); }
        "#;
        let program = Arc::new(TextProgram::compile(source).unwrap());
        let mut instance = TextInstance::new(program, vec![]).unwrap();
        let mut host = Recorder {
            calls: 0,
            fail: false,
            logs: vec![],
        };
        instance
            .handle(&Trigger::Start, &mut host, &mut Budget::default())
            .unwrap();
        assert_eq!(instance.debug().pending, 64);
        instance
            .handle(
                &Trigger::Update { dt: 0.1 },
                &mut host,
                &mut Budget::default(),
            )
            .unwrap();
        assert_eq!(instance.debug().pending, 1);
    }

    #[test]
    fn print_and_debug_go_to_the_host_log() {
        let program = Arc::new(
            TextProgram::compile(br#"fn on_start() { print("hello"); debug("world"); }"#).unwrap(),
        );
        let mut instance = TextInstance::new(program, vec![]).unwrap();
        let mut host = Recorder {
            calls: 0,
            fail: false,
            logs: vec![],
        };
        instance
            .handle(&Trigger::Start, &mut host, &mut Budget::default())
            .unwrap();
        assert_eq!(host.logs, ["hello", "world"]);
    }

    #[test]
    fn print_and_debug_reject_non_strings() {
        for source in [
            br#"fn on_start() { print(42); }"#.as_slice(),
            br#"fn on_start() { debug([1]); }"#.as_slice(),
        ] {
            let program = Arc::new(TextProgram::compile(source).unwrap());
            let mut instance = TextInstance::new(program, vec![]).unwrap();
            let mut host = Recorder {
                calls: 0,
                fail: false,
                logs: vec![],
            };
            let fault = instance
                .handle(&Trigger::Start, &mut host, &mut Budget::default())
                .unwrap_err();
            assert_eq!(fault.code(), codes::HOST_ARGUMENT, "{fault}");
            assert!(host.logs.is_empty());
        }
    }
}
