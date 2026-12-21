//! The synchronous host bridge: host functions, `print`/`debug` and timers as Rhai
//! native functions that forward each call to the handling thread.
use super::{
    HostBinding, Request,
    convert::{dynamic_to_value, value_to_dynamic},
};
use crate::{Trap, codes};
use rhai::{Dynamic, Engine, EvalAltResult, ImmutableString, Module, Position, Shared};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        mpsc::{self, SyncSender},
    },
};

#[derive(Default)]
struct Namespace {
    functions: Vec<(String, HostBinding)>,
    children: BTreeMap<String, Namespace>,
}

impl Namespace {
    fn insert(&mut self, segments: &[&str], binding: HostBinding) {
        if let [function] = segments {
            self.functions.push(((*function).to_owned(), binding));
        } else if let Some((first, rest)) = segments.split_first() {
            self.children
                .entry((*first).to_owned())
                .or_default()
                .insert(rest, binding);
        }
    }

    fn into_module(self, sender: &SyncSender<Request>, trap: &Arc<Mutex<Option<Trap>>>) -> Module {
        let mut module = Module::new();
        for (name, binding) in self.functions {
            register_binding(
                &mut module,
                &name,
                binding,
                sender.clone(),
                Arc::clone(trap),
            );
        }
        for (name, child) in self.children {
            module.set_sub_module(name, Shared::new(child.into_module(sender, trap)));
        }
        module
    }
}

pub(super) fn install_host_functions(
    engine: &mut Engine,
    bindings: &[HostBinding],
    sender: &SyncSender<Request>,
    trap: &Arc<Mutex<Option<Trap>>>,
) {
    for name in ["print", "debug"] {
        let sender = sender.clone();
        let slot = Arc::clone(trap);
        engine.register_fn(
            name,
            move |message: ImmutableString| -> Result<ImmutableString, Box<EvalAltResult>> {
                if message.len() > crate::MAX_STRING_BYTES {
                    return Err(capture_trap(&slot, Trap::Memory));
                }
                let (reply, answer) = mpsc::sync_channel(0);
                sender
                    .send(Request::Log {
                        message: message.to_string(),
                        reply,
                    })
                    .map_err(|_| {
                        capture_trap(&slot, Trap::host(codes::HOST_FAILED, "log bridge closed"))
                    })?;
                answer
                    .recv()
                    .map_err(|_| {
                        capture_trap(
                            &slot,
                            Trap::host(codes::HOST_FAILED, "log bridge reply closed"),
                        )
                    })?
                    .map_err(|e| capture_trap(&slot, e))?;
                Ok(message)
            },
        );
        let slot = Arc::clone(trap);
        engine.register_fn(
            name,
            move |_value: Dynamic| -> Result<ImmutableString, Box<EvalAltResult>> {
                Err(capture_trap(
                    &slot,
                    Trap::host(codes::HOST_ARGUMENT, "print/debug requires a string"),
                ))
            },
        );
    }
    let mut roots: BTreeMap<String, Namespace> = BTreeMap::new();
    roots.insert("engine".to_owned(), Namespace::default());
    for binding in bindings {
        let mut segments = binding.name.split('.');
        if let Some(root) = segments.next() {
            roots
                .entry(root.to_owned())
                .or_default()
                .insert(&segments.collect::<Vec<_>>(), binding.clone());
        }
    }
    for (name, namespace) in roots {
        let mut module = namespace.into_module(sender, trap);
        if name == "engine" {
            install_after(&mut module, sender.clone(), Arc::clone(trap));
        }
        engine.register_static_module(name, Shared::new(module));
    }
}

fn runtime_error() -> Box<EvalAltResult> {
    EvalAltResult::ErrorRuntime(Dynamic::from("text host call failed"), Position::NONE).into()
}

fn capture_trap(slot: &Arc<Mutex<Option<Trap>>>, trapped: Trap) -> Box<EvalAltResult> {
    if let Ok(mut slot) = slot.lock() {
        *slot = Some(trapped);
    }
    runtime_error()
}

fn invoke(
    binding: &HostBinding,
    values: &[Dynamic],
    sender: &SyncSender<Request>,
    slot: &Arc<Mutex<Option<Trap>>>,
) -> Result<Dynamic, Box<EvalAltResult>> {
    let args = binding
        .sig
        .params
        .iter()
        .zip(values)
        .map(|(param, value)| dynamic_to_value(param.ty, value))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| capture_trap(slot, e))?;
    crate::check_args(&binding.name, &binding.sig, &args)
        .map_err(|e| capture_trap(slot, e.into()))?;
    let (reply, answer) = mpsc::sync_channel(0);
    sender
        .send(Request::Call {
            binding: binding.clone(),
            args,
            reply,
        })
        .map_err(|_| capture_trap(slot, Trap::host(codes::HOST_FAILED, "host bridge closed")))?;
    let value = answer
        .recv()
        .map_err(|_| {
            capture_trap(
                slot,
                Trap::host(codes::HOST_FAILED, "host bridge reply closed"),
            )
        })?
        .map_err(|e| capture_trap(slot, e))?;
    value_to_dynamic(&value).map_err(|e| capture_trap(slot, e))
}

macro_rules! register_arity {
    ($module:expr, $name:expr, $binding:expr, $sender:expr, $slot:expr; $($arg:ident),*) => {{
        let binding = $binding.clone();
        let sender = $sender.clone();
        let slot = Arc::clone(&$slot);
        $module.set_native_fn($name, move |$($arg: Dynamic),*| -> Result<Dynamic, Box<EvalAltResult>> {
            let args: Vec<Dynamic> = vec![$($arg),*];
            invoke(&binding, &args, &sender, &slot)
        });
    }};
}

fn register_binding(
    module: &mut Module,
    name: &str,
    binding: HostBinding,
    sender: SyncSender<Request>,
    slot: Arc<Mutex<Option<Trap>>>,
) {
    match binding.sig.params.len() {
        0 => register_arity!(module, name, binding, sender, slot;),
        1 => register_arity!(module, name, binding, sender, slot; a),
        2 => register_arity!(module, name, binding, sender, slot; a,b),
        3 => register_arity!(module, name, binding, sender, slot; a,b,c),
        4 => register_arity!(module, name, binding, sender, slot; a,b,c,d),
        5 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e),
        6 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f),
        7 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g),
        8 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h),
        9 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h,i),
        10 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h,i,j),
        11 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h,i,j,k),
        12 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h,i,j,k,l),
        13 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h,i,j,k,l,m),
        14 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h,i,j,k,l,m,n),
        15 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h,i,j,k,l,m,n,o),
        16 => register_arity!(module, name, binding, sender, slot; a,b,c,d,e,f,g,h,i,j,k,l,m,n,o,p),
        _ => unreachable!("signature validation caps parameters at 16"),
    }
}

fn install_after(module: &mut Module, sender: SyncSender<Request>, slot: Arc<Mutex<Option<Trap>>>) {
    module.set_native_fn(
        "after",
        move |delay: f64, function: ImmutableString| -> Result<(), Box<EvalAltResult>> {
            let (reply, answer) = mpsc::sync_channel(0);
            sender
                .send(Request::After {
                    delay,
                    function: function.to_string(),
                    reply,
                })
                .map_err(|_| {
                    capture_trap(&slot, Trap::host(codes::HOST_FAILED, "timer bridge closed"))
                })?;
            answer
                .recv()
                .map_err(|_| {
                    capture_trap(
                        &slot,
                        Trap::host(codes::HOST_FAILED, "timer bridge reply closed"),
                    )
                })?
                .map_err(|e| capture_trap(&slot, e))
        },
    );
}
