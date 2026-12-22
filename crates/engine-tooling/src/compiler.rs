//! Compile external Rust gameplay together with the engine into unique native
//! executable generations. No Rust ABI crosses a dynamically loaded boundary.

mod cargo;
mod diagnostics;
mod engine_source;
mod fingerprint;
mod generation;
mod native;
mod process;
mod workspace;

pub use generation::{GenerationExit, GenerationManager, GenerationRole, RunningGeneration};
pub use native::NativeCompiler;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;

static GENERATION_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Every field except `target_dir` affects generation identity. `main_source` is
/// the host's real native entry point and may invoke unrestricted public engine/game
/// APIs. `target_dir` only shares Cargo's dependency output between caches; it
/// defaults to `<cache_root>/target`.
#[derive(Clone, Debug)]
pub struct CompileRequest {
    /// The engine checkout to build against.
    pub engine_root: PathBuf,
    /// The `Cargo.toml` of the game crate.
    pub project_manifest: PathBuf,
    /// Where generations are written.
    pub cache_root: PathBuf,
    /// The source of the generated entry point.
    pub main_source: String,
    /// Cargo features enabled on the game crate dependency.
    pub features: Vec<String>,
    /// The Rust target triple; `None` builds for the host.
    pub target: Option<String>,
    /// Build with the release profile.
    pub release: bool,
    /// Pass `--offline` to Cargo.
    pub offline: bool,
    /// A shared Cargo target directory.
    pub target_dir: Option<PathBuf>,
}

/// A successfully built generation.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuildArtifact {
    /// Digest of the sources, toolchain and request the build used.
    pub fingerprint: String,
    /// The unique generation name.
    pub generation: String,
    /// The runtime executable inside `directory`.
    pub executable: PathBuf,
    /// The generation directory.
    pub directory: PathBuf,
    /// Engine source warnings and compiler messages, as JSON.
    pub diagnostics: Vec<serde_json::Value>,
}

/// Result of compile-only validation. No executable or generation is retained.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CheckReport {
    /// Digest of the sources, toolchain and request that were checked.
    pub fingerprint: String,
    /// Engine source warnings and compiler messages, as JSON.
    pub diagnostics: Vec<serde_json::Value>,
}

/// Why a build, check or generation process operation failed.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BuildFailure {
    /// A stable diagnostic code, such as `compiler.build` or `process.ready`.
    pub code: String,
    /// A description of the failure.
    pub message: String,
    /// Engine source warnings and compiler messages collected before the failure.
    pub diagnostics: Vec<serde_json::Value>,
    /// Captured standard error of the failed tool, or empty.
    pub stderr: String,
    /// Exit code of the failed tool, when it has one.
    pub exit_code: Option<i32>,
    /// The operation was cancelled.
    pub cancelled: bool,
}

impl std::fmt::Display for BuildFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.code, self.message)
    }
}
impl std::error::Error for BuildFailure {}

fn failure(code: &str, message: impl ToString) -> BuildFailure {
    BuildFailure {
        code: code.to_owned(),
        message: message.to_string(),
        diagnostics: Vec::new(),
        stderr: String::new(),
        exit_code: None,
        cancelled: false,
    }
}

fn io_error(error: std::io::Error) -> BuildFailure {
    failure("compiler.io", error)
}

fn cancelled() -> BuildFailure {
    let mut result = failure("compiler.cancelled", "Compilation cancelled");
    result.cancelled = true;
    result
}

#[cfg(test)]
pub(crate) mod test_support;
