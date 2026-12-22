//! Transport-level errors. Tool failures are not errors of the server: they are
//! reported to the client as structured results (see [`crate::ToolFailure`]).

use std::io;

/// Why a server could not be built or a connection could not be served.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// Reading, writing or flushing a stream failed.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// The project root cannot be canonicalised or is not a directory.
    #[error("MCP project root is not an accessible directory")]
    InvalidRoot,
    /// A message exceeded the input limit, or the input ended inside a message.
    #[error("oversized or unterminated JSON-RPC message")]
    InvalidFraming,
    /// The server configuration is inconsistent (for example two tools with the
    /// same name).
    #[error("invalid MCP server configuration: {0}")]
    InvalidConfig(String),
}

/// The result of building or running a server.
pub type Result<T> = std::result::Result<T, Error>;
