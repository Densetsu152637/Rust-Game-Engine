//! Native Rust game compilation and authoring tools. Game code executes with the
//! host user's native privileges; compilation is not a sandbox.
#![deny(
    missing_docs,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines
)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

// The project fixture of the integration tests, which unit tests share, uses the public name.
#[cfg(all(test, feature = "lightmap"))]
extern crate self as engine_tooling;

pub mod arguments;
pub mod artifacts;
mod boundary;
pub mod cli;
pub mod compiler;
pub mod game_location;
#[cfg(feature = "lightmap")]
pub mod lightmap;
pub mod mcp_tools;
pub mod packaging;
pub mod play_host;
pub mod runtime_entry;
