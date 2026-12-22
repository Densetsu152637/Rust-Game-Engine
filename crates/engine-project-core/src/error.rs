//! The diagnostic error every project crate returns.
use serde::{Deserialize, Serialize};
use std::{fmt, path::PathBuf};

/// One problem, with its location.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Diagnostic {
    /// Stable diagnostic code.
    pub code: String,
    /// Severity name.
    pub severity: String,
    /// File the diagnostic refers to.
    pub file: PathBuf,
    /// Location within the file.
    pub path: String,
    /// Human-readable message.
    pub message: String,
}

/// The error of the project crates.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Error {
    /// The diagnostics of the failure.
    pub diagnostics: Vec<Diagnostic>,
}

impl Error {
    /// An error with one diagnostic.
    pub fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            diagnostics: vec![Diagnostic {
                code: code.into(),
                severity: "error".into(),
                file: PathBuf::new(),
                path: String::new(),
                message: message.into(),
            }],
        }
    }
    /// Prefixes every diagnostic message with `context` (for example an entity or cell name).
    pub fn with_context(mut self, context: &str) -> Self {
        for diagnostic in &mut self.diagnostics {
            diagnostic.message = format!("{context}: {}", diagnostic.message);
        }
        self
    }
    /// Sets the file and path of the first diagnostic.
    pub fn at(mut self, file: impl Into<PathBuf>, path: impl Into<String>) -> Self {
        if let Some(diagnostic) = self.diagnostics.first_mut() {
            diagnostic.file = file.into();
            diagnostic.path = path.into();
        }
        self
    }
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, item) in self.diagnostics.iter().enumerate() {
            if index != 0 {
                writeln!(f)?;
            }
            write!(f, "{}: {}", item.code, item.message)?;
        }
        Ok(())
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::new("project.file.io", value.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self::new("project.document.malformed", value.to_string())
    }
}
/// Result type of the project crates.
pub type Result<T> = std::result::Result<T, Error>;
