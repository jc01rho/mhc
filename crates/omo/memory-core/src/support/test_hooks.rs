//! Test-only fault-injection seam for the watermark temporary-file cleanup path.
//! The temporary name is random, so a test cannot pre-create the path it will clean up;
//! arming this hook makes the next cleanup removal fail deterministically (#11353).

use std::sync::atomic::{AtomicBool, Ordering};

static REMOVE_FAILURE_ARMED: AtomicBool = AtomicBool::new(false);

/// Arms the next watermark cleanup removal to fail. Tests must disarm in all outcomes.
pub(crate) fn arm_watermark_remove_failure() {
    REMOVE_FAILURE_ARMED.store(true, Ordering::SeqCst);
}

/// Disarms the cleanup-removal failure hook.
pub(crate) fn disarm_watermark_remove_failure() {
    REMOVE_FAILURE_ARMED.store(false, Ordering::SeqCst);
}

pub(crate) fn watermark_remove_failure_armed() -> bool {
    REMOVE_FAILURE_ARMED.load(Ordering::SeqCst)
}

/// The deterministic cleanup failure: EACCES, matching upstream's injected `code`.
pub(crate) fn watermark_cleanup_error() -> std::io::Error {
    std::io::Error::from_raw_os_error(libc::EACCES)
}
