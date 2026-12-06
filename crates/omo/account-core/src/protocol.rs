//! omo `packages/account-core/src/protocol.ts` (partial): the sign-in error type and the
//! platform enum. The zod schemas and service-refusal types are open scope for the next
//! slice of the v5.1.99 track.

use std::fmt;

/// `platformSchema`: the platforms OmO sign-in supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Macos,
    Linux,
    Windows,
}

impl Platform {
    pub fn as_str(&self) -> &'static str {
        match self {
            Platform::Macos => "macos",
            Platform::Linux => "linux",
            Platform::Windows => "windows",
        }
    }
}

impl fmt::Display for Platform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// `SignInError`: a sign-in failure. `retryable` marks failures worth retrying.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignInError {
    pub message: String,
    pub retryable: bool,
}

impl SignInError {
    pub fn new(message: impl Into<String>, retryable: bool) -> Self {
        Self {
            message: message.into(),
            retryable,
        }
    }
}

impl fmt::Display for SignInError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SignInError {}
