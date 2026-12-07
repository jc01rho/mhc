//! omo `packages/account-core/src/recovery-clock.ts`: the OS continuous clock plus a boot
//! identity that refresh recovery measures elapsed time with. `performance.now`/`hrtime` stop
//! during suspend on some platforms, so recovery never uses a process epoch or a wall-time
//! derived boot date.
//!
//! Linux reads `/proc`. The macOS (`mach_continuous_time` + `kern.bootsessionuuid`) and
//! Windows (`GetTickCount64` + `SystemBootEnvironmentInformation`) readers need FFI and are
//! open scope; until then those platforms answer `None`, which TS treats as an explicit loss
//! of proof, never a wall-clock fallback.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecoveryClockReading {
    pub wall_time_ms: i64,
    pub continuous_time_ms: f64,
    pub boot_id: String,
}

impl RecoveryClockReading {
    /// `clockSchema`: a nonnegative safe-integer wall time, a finite nonnegative continuous
    /// time, and a nonempty boot id.
    pub fn is_valid(&self) -> bool {
        (0..=MAX_SAFE_INTEGER).contains(&self.wall_time_ms)
            && self.continuous_time_ms.is_finite()
            && self.continuous_time_ms >= 0.0
            && !self.boot_id.is_empty()
    }
}

/// `Number.MAX_SAFE_INTEGER`.
pub const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

pub fn read_recovery_clock() -> Option<RecoveryClockReading> {
    if cfg!(target_os = "linux") {
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
        parse_linux_clock(&boot, &uptime, chrono::Utc::now().timestamp_millis())
    } else {
        None
    }
}

/// The Linux branch over already-read `/proc` contents.
pub fn parse_linux_clock(
    boot: &str,
    uptime: &str,
    wall_time_ms: i64,
) -> Option<RecoveryClockReading> {
    let boot_id = boot.trim();
    let seconds: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    let continuous_time_ms = seconds * 1000.0;
    static BOOT_SHAPE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^[a-f0-9-]{36}$").expect("static regex"));
    if !BOOT_SHAPE.is_match(boot_id) || !continuous_time_ms.is_finite() || continuous_time_ms < 0.0
    {
        return None;
    }
    let reading = RecoveryClockReading {
        wall_time_ms,
        continuous_time_ms,
        boot_id: boot_id.to_owned(),
    };
    reading.is_valid().then_some(reading)
}
