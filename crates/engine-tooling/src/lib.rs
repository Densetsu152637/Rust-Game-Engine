//! Native Rust game compilation and authoring tools. Game code executes with the
//! host user's native privileges; compilation is not a sandbox.

pub mod arguments;
pub mod artifacts;
mod boundary;
pub mod cli;
pub mod compiler;
pub mod game_location;
pub mod mcp_tools;
pub mod packaging;
pub mod play_host;
pub mod runtime_entry;
