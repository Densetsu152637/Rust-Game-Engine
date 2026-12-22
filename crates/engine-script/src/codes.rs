//! Stable diagnostic and trap codes of the script core.
//!
//! Codes are API: tools, tests and documentation match on them, never on messages.

/// Trap: the per-tick fuel budget ran out (or a `while` hit its iteration bound).
pub const FUEL_EXHAUSTED: &str = "script.fuel.exhausted";
/// Trap: instance state, a string or the pending-wait list outgrew its limit.
pub const MEMORY_LIMIT: &str = "script.memory.limit";
/// Trap: guest call depth exceeded the budget.
pub const CALL_DEPTH: &str = "script.call.depth";
/// Trap: a host function argument failed type, finiteness or size validation.
pub const HOST_ARGUMENT: &str = "script.host.argument";
/// Trap: a host function reported failure.
pub const HOST_FAILED: &str = "script.host.failed";
/// Trap: the script used a capability its component did not grant.
pub const CAPABILITY_DENIED: &str = "script.capability.denied";
/// Trap: a non-finite number reached a boundary.
pub const VALUE_NONFINITE: &str = "script.value.nonfinite";
/// Trap: the per-tick emit budget was exceeded.
pub const EVENT_LIMIT: &str = "script.event.limit";
/// Trap: the spawn budget was exceeded (reserved; spawn is not shipped).
pub const SPAWN_LIMIT: &str = "script.spawn.limit";

/// Start-time: a script function signature has no registered implementation.
pub const FUNCTION_UNREGISTERED: &str = "script.function.unregistered";
/// Start-time: a registered implementation disagrees with the declared signature.
pub const FUNCTION_SIGNATURE: &str = "script.function.signature";
/// A function name was registered twice.
pub const FUNCTION_DUPLICATE: &str = "script.function.duplicate";
/// A function declaration or name is malformed (including reserved `engine.*`).
pub const FUNCTION_INVALID: &str = "script.function.invalid";

/// Project-aware: a `call` node names a function that is not declared.
pub const CALL_UNKNOWN: &str = "script.call.unknown";
/// Project-aware: a `call` node's ports or flow use disagree with the signature.
pub const CALL_PORTS: &str = "script.call.ports";
/// Project-aware: a constant component name is not in the catalog.
pub const CAPABILITY_UNKNOWN_COMPONENT: &str = "script.capability.unknown_component";

/// An instance variable override names no variable or has the wrong type.
pub const VARIABLE_INVALID: &str = "script.variable.invalid";

/// Text source was malformed, too large, or not UTF-8.
pub const TEXT_PARSE: &str = "script.text.parse";
/// A declared text handler has the wrong arity or is absent.
pub const TEXT_HANDLER: &str = "script.text.handler_missing";
/// Static text event declarations are malformed.
pub const TEXT_EVENTS: &str = "script.text.events";
/// The build has no text scripting backend (feature `text-scripting` is off).
pub const TEXT_DISABLED: &str = "script.text.disabled";

/// `script_graph` kind rules.
pub mod graph {
    /// The graph has no `on_start`, `on_update`, `on_event` or `on_stop` entry.
    pub const ENTRY_MISSING: &str = "script.graph.entry_missing";
    /// No entry node reaches a flow node.
    pub const UNREACHABLE: &str = "script.graph.unreachable";
    /// A value is read where the node that produces it has not run.
    pub const VALUE_UNAVAILABLE: &str = "script.graph.value_unavailable";
    /// A flow port has too many edges, or flows merge into one node.
    pub const FLOW_FANOUT: &str = "script.graph.flow_fanout";
    /// A literal loop exceeds [`MAX_STATIC_LOOP`](crate::graph::MAX_STATIC_LOOP).
    pub const LOOP_BOUND: &str = "script.graph.loop_bound";
    /// A `wait` node appears inside a function.
    pub const LATENT_IN_FUNCTION: &str = "script.graph.latent_in_function";
    /// A call names a function the document does not define.
    pub const FUNCTION_UNKNOWN: &str = "script.graph.function_unknown";
    /// A function is defined twice.
    pub const FUNCTION_DUPLICATE: &str = "script.graph.function_duplicate";
    /// A function calls itself, directly or indirectly.
    pub const FUNCTION_RECURSIVE: &str = "script.graph.function_recursive";
    /// The extra ports of a function, return or call node do not fit.
    pub const FUNCTION_PORTS: &str = "script.graph.function_ports";
    /// An event name is not lower-case dotted segments within 128 bytes.
    pub const EVENT_NAME: &str = "script.graph.event_name";
    /// A constant is not a finite, in-limit value of its declared type.
    pub const CONST_TYPE: &str = "script.graph.const_type";
    /// An operand type does not match the port it feeds.
    pub const TYPE_MISMATCH: &str = "script.graph.type_mismatch";
    /// The compiled script exceeds the op or register limit.
    pub const CODE_SIZE: &str = "script.graph.code_size";
}

/// Every code above, for coverage checks and documentation.
pub const ALL: &[&str] = &[
    FUEL_EXHAUSTED,
    MEMORY_LIMIT,
    CALL_DEPTH,
    HOST_ARGUMENT,
    HOST_FAILED,
    CAPABILITY_DENIED,
    VALUE_NONFINITE,
    EVENT_LIMIT,
    SPAWN_LIMIT,
    FUNCTION_UNREGISTERED,
    FUNCTION_SIGNATURE,
    FUNCTION_DUPLICATE,
    FUNCTION_INVALID,
    CALL_UNKNOWN,
    CALL_PORTS,
    CAPABILITY_UNKNOWN_COMPONENT,
    VARIABLE_INVALID,
    TEXT_PARSE,
    TEXT_HANDLER,
    TEXT_EVENTS,
    TEXT_DISABLED,
    graph::ENTRY_MISSING,
    graph::UNREACHABLE,
    graph::VALUE_UNAVAILABLE,
    graph::FLOW_FANOUT,
    graph::LOOP_BOUND,
    graph::LATENT_IN_FUNCTION,
    graph::FUNCTION_UNKNOWN,
    graph::FUNCTION_DUPLICATE,
    graph::FUNCTION_RECURSIVE,
    graph::FUNCTION_PORTS,
    graph::EVENT_NAME,
    graph::CONST_TYPE,
    graph::TYPE_MISMATCH,
    graph::CODE_SIZE,
];
