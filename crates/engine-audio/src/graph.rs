//! Validated procedural DSP graphs using the shared authored graph document.
mod compile;
mod runtime;
mod schema;
mod stream;
pub use compile::{CompiledGraph, compile};
pub use runtime::{GraphInstance, ParameterUpdate};
pub use schema::kind;
pub use stream::{ProceduralState, ProceduralStatus, ProceduralStream};
/// Most nodes in one graph.
pub const MAX_NODES: usize = 256;
/// Most parameters in one graph.
pub const MAX_PARAMETERS: usize = 64;
/// Most frames in one render call.
pub const MAX_RENDER_FRAMES: usize = 4096;
/// Aggregate delay storage limit in mono frames.
pub const MAX_DELAY_FRAMES: usize = 1_048_576;
/// Largest accepted intermediate signal magnitude.
pub const MAX_SIGNAL: f32 = 1_000_000.;
