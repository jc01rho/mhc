//! omo packages/account-core/src/keychain-helper/test-preload.ts: the marks a test run carries,
//! and the one guard on the signed helper.
//!
//! Upstream reads Bun.secrets for an injected in-memory stand-in and Bun.main for a test file.
//! This port has neither: a test injects a fake spawner, and this module supplies the other half —
//! the environment mark a test sets on the children it starts, and the refusal a port that would
//! reach for the real helper under that mark answers with.

use std::fmt;

/// The environment mark of a test run, for the processes a test starts: the upstream preload sets
/// it in process.env, so a child the test starts with that environment carries it.
pub const TEST_RUN_MARK: &str = "OMO_TEST_RUN";

/// Whether this process runs under a test run's environment mark.
#[must_use]
pub fn under_test_run(mark: Option<&str>) -> bool {
    let mark = mark
        .map(str::to_string)
        .or_else(|| std::env::var(TEST_RUN_MARK).ok());
    mark.as_deref() == Some("1")
}

/// The guard on the signed keychain helper (security owner's order on the 2026-11-26 incident): in
/// a test run, a port that would resolve, verify, pin or spawn the real helper is refused, by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainHelperUnderTestPreload {
    pub port: String,
}

impl fmt::Display for KeychainHelperUnderTestPreload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} reached for the signed keychain helper under the test preload; a test injects a fake spawner (resolve_helper_access's spawn option) instead",
            self.port
        )
    }
}

impl std::error::Error for KeychainHelperUnderTestPreload {}
