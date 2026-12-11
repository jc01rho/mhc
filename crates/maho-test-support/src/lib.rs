//! Test support shared by every maho crate.
//!
//! - [`golden`]: byte-exact comparison against fixtures generated from senpi by `tools/golden`.
//!   There is no update mode: fixtures only come from the generator.
//! - [`vterm`]: a port of senpi's `packages/tui/test/virtual-terminal.ts` backed by the `vt100`
//!   crate, serializing screens in the same JSON cell format as `tools/golden/run.mjs`.
//! - [`faux`]: scripted-turn helpers reading the same `tools/golden/scripts/<name>.json` files
//!   that `tools/golden/faux-harness.mjs` feeds to senpi's faux provider.

pub mod faux;
pub mod golden;
pub mod vterm;

/// Test-only TMPDIR override. `std::env::set_var` is `unsafe` in edition 2024 and most crates forbid
/// unsafe code, so the write rides this crate's single allow. Serialized by a process-wide lock;
/// [`TmpdirGuard`]'s drop restores the previous value.
pub fn set_tmpdir(root: &std::path::Path) -> (TmpdirGuard, std::sync::MutexGuard<'static, ()>) {
    static ENV_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    let lock = ENV_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .expect("env lock");
    let previous = std::env::var_os("TMPDIR");
    // SAFETY: serialized by ENV_LOCK; restored by TmpdirGuard's drop.
    #[allow(unsafe_code)]
    unsafe {
        std::env::set_var("TMPDIR", root)
    };
    (TmpdirGuard { previous }, lock)
}

/// Restores the previous `TMPDIR` on drop. Pair with the lock returned by [`set_tmpdir`].
pub struct TmpdirGuard {
    previous: Option<std::ffi::OsString>,
}
impl Drop for TmpdirGuard {
    fn drop(&mut self) {
        // SAFETY: serialized by the ENV_LOCK held alongside this guard; restored on drop.
        #[allow(unsafe_code)]
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var("TMPDIR", value),
                None => std::env::remove_var("TMPDIR"),
            }
        }
    }
}

#[cfg(feature = "sdk")]
pub mod faux_session;
