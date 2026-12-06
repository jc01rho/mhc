//! Typed memory tool errors matching TypeScript error envelopes.
//! Source: packages/memory-core/src/tools/tool-errors.ts.

use std::fmt;
use std::path::PathBuf;

/// Machine-readable reason for a memory tool failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryToolErrorKind {
    Other,
    StaleRead {
        file_path: PathBuf,
        expected: String,
        actual: Option<String>,
    },
    CommitHookRefused,
}

/// Error returned by memory tool operations with human-readable error messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryToolError {
    pub message: String,
    pub kind: MemoryToolErrorKind,
}

impl MemoryToolError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: MemoryToolErrorKind::Other,
        }
    }

    pub(crate) fn stale_read(file_path: PathBuf, expected: String, actual: Option<String>) -> Self {
        let message = format!(
            "memory: {} changed since your read (expected {}, now {}). Re-read it and retry.",
            file_path.display(),
            expected,
            actual.as_deref().unwrap_or("missing")
        );
        Self {
            message,
            kind: MemoryToolErrorKind::StaleRead {
                file_path,
                expected,
                actual,
            },
        }
    }

    pub(crate) fn commit_hook_refused(detail: &str) -> Self {
        Self {
            message: format!(
                "memory: the repository's commit hook refused this write, so nothing was saved: {}",
                detail.trim()
            ),
            kind: MemoryToolErrorKind::CommitHookRefused,
        }
    }
}

impl fmt::Display for MemoryToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for MemoryToolError {}
