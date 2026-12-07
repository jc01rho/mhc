//! omo `packages/account-core/src/recovery-clock.ts`: the OS continuous clock plus a boot
//! identity that refresh recovery measures elapsed time with. `performance.now`/`hrtime` stop
//! during suspend on some platforms, so recovery never uses a process epoch or a wall-time
//! derived boot date.
//!
//! Linux reads `/proc`, macOS reads `mach_continuous_time` with `kern.bootsessionuuid`, and
//! Windows reads `GetTickCount64` with the `BootIdentifier` of
//! `SystemBootEnvironmentInformation`. Each platform's raw answers pass through a pure
//! `parse_*_clock` that only accepts a reading inside the clock schema; the `darwin` and
//! `windows` modules just collect those answers and hold the only `unsafe`. A platform
//! without a reader, or whose call fails, answers `None`, which TS treats as an explicit
//! loss of proof, never a wall-clock fallback.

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

/// The 36-character UUID text Linux (`boot_id`) and macOS (`kern.bootsessionuuid`) report.
static BOOT_SHAPE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^[a-f0-9-]{36}$").expect("static regex"));

pub fn read_recovery_clock() -> Option<RecoveryClockReading> {
    read_platform_clock(chrono::Utc::now().timestamp_millis())
}

#[cfg(target_os = "linux")]
fn read_platform_clock(wall_time_ms: i64) -> Option<RecoveryClockReading> {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    parse_linux_clock(&boot, &uptime, wall_time_ms)
}

#[cfg(target_os = "macos")]
fn read_platform_clock(wall_time_ms: i64) -> Option<RecoveryClockReading> {
    parse_darwin_clock(&darwin::sample(), wall_time_ms)
}

#[cfg(windows)]
fn read_platform_clock(wall_time_ms: i64) -> Option<RecoveryClockReading> {
    parse_windows_clock(&windows::sample(), wall_time_ms)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn read_platform_clock(_wall_time_ms: i64) -> Option<RecoveryClockReading> {
    None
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

/// What the macOS clock calls answered, before any of it is trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DarwinClockSample {
    /// `mach_timebase_info`'s return value (`KERN_SUCCESS` is 0) and the ratio it wrote.
    pub timebase_status: i32,
    pub timebase_numer: u32,
    pub timebase_denom: u32,
    /// `sysctlbyname("kern.bootsessionuuid")`'s return value (0 on success) and the
    /// zero-filled buffer it wrote the UUID text into.
    pub boot_session_status: i32,
    pub boot_session: Vec<u8>,
    /// `mach_continuous_time`: ticks since boot, sleep included.
    pub continuous_ticks: u64,
}

/// The macOS branch over already-sampled answers.
pub fn parse_darwin_clock(
    sample: &DarwinClockSample,
    wall_time_ms: i64,
) -> Option<RecoveryClockReading> {
    if sample.timebase_status != 0
        || sample.boot_session_status != 0
        || sample.timebase_numer == 0
        || sample.timebase_denom == 0
    {
        return None;
    }
    // `split` always yields at least one piece, so an empty buffer reaches the shape check as
    // an empty id rather than through a separate None branch.
    let uuid = sample
        .boot_session
        .split(|byte| *byte == 0)
        .next()
        .unwrap_or(&[]);
    let boot_id = std::str::from_utf8(uuid).ok()?;
    if !BOOT_SHAPE.is_match(boot_id) {
        return None;
    }
    let nanoseconds = u128::from(sample.continuous_ticks) * u128::from(sample.timebase_numer)
        / u128::from(sample.timebase_denom);
    let reading = RecoveryClockReading {
        wall_time_ms,
        continuous_time_ms: nanoseconds as f64 / 1_000_000.0,
        boot_id: boot_id.to_owned(),
    };
    reading.is_valid().then_some(reading)
}

/// The `BootIdentifier` GUID that opens `SYSTEM_BOOT_ENVIRONMENT_INFORMATION`.
const WINDOWS_BOOT_IDENTIFIER_LEN: usize = 16;

/// What the Windows clock calls answered, before any of it is trusted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsClockSample {
    /// `NtQuerySystemInformation(SystemBootEnvironmentInformation)`'s `NTSTATUS` (0 on
    /// success) and the byte count it reported writing.
    pub status: i32,
    pub returned: u32,
    /// The `SYSTEM_BOOT_ENVIRONMENT_INFORMATION` buffer, which opens with the boot GUID.
    pub boot_environment: [u8; 32],
    /// `GetTickCount64`: milliseconds since boot, sleep included.
    pub tick_count_ms: u64,
}

/// The Windows branch over already-sampled answers: the boot GUID as lowercase hex.
pub fn parse_windows_clock(
    sample: &WindowsClockSample,
    wall_time_ms: i64,
) -> Option<RecoveryClockReading> {
    // The boot id is the 16-byte GUID as 32 lowercase hex characters, not a 36-character UUID;
    // `is_valid` only requires it to be nonempty, so the Windows shape survives the schema.
    let guid = &sample.boot_environment[..WINDOWS_BOOT_IDENTIFIER_LEN];
    let wrote_guid = sample.returned as usize >= WINDOWS_BOOT_IDENTIFIER_LEN;
    if sample.status != 0 || !wrote_guid || guid.iter().all(|byte| *byte == 0) {
        return None;
    }
    let reading = RecoveryClockReading {
        wall_time_ms,
        continuous_time_ms: sample.tick_count_ms as f64,
        boot_id: guid.iter().map(|byte| format!("{byte:02x}")).collect(),
    };
    reading.is_valid().then_some(reading)
}

/// The macOS reads: `mach_continuous_time` and `mach_timebase_info` from libSystem and the
/// `kern.bootsessionuuid` sysctl, returned raw for `parse_darwin_clock`. `libc` marks
/// `mach_timebase_info` deprecated and has no `mach_continuous_time`, so both are declared here,
/// as the workspace's other macOS callers do.
// SAFETY (module-wide): the only `unsafe` is the three documented system calls in `sample`.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod darwin {
    use std::ffi::{c_int, c_void};

    use super::DarwinClockSample;

    /// `mach_timebase_info_data_t`: a tick is `numer / denom` nanoseconds.
    #[repr(C)]
    #[derive(Default)]
    struct MachTimebaseInfo {
        numer: u32,
        denom: u32,
    }

    unsafe extern "C" {
        fn mach_continuous_time() -> u64;
        fn mach_timebase_info(info: *mut MachTimebaseInfo) -> c_int;
    }

    /// Room for the 36 UUID characters and their NUL, with margin.
    const BOOT_SESSION_BUFFER_LEN: usize = 128;

    pub(super) fn sample() -> DarwinClockSample {
        let mut timebase = MachTimebaseInfo::default();
        // SAFETY: `timebase` is a live `mach_timebase_info_data_t` that the call fills in.
        let timebase_status = unsafe { mach_timebase_info(&mut timebase) };

        let mut boot_session = [0_u8; BOOT_SESSION_BUFFER_LEN];
        let mut size = boot_session.len();
        // SAFETY: the name is a NUL-terminated literal, `boot_session` is writable for `size`
        // bytes, and no new value is set (null pointer, zero length).
        let boot_session_status = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                boot_session.as_mut_ptr().cast::<c_void>(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };

        // SAFETY: `mach_continuous_time` takes no arguments and only reads the clock.
        let continuous_ticks = unsafe { mach_continuous_time() };

        DarwinClockSample {
            timebase_status,
            timebase_numer: timebase.numer,
            timebase_denom: timebase.denom,
            boot_session_status,
            boot_session: boot_session.to_vec(),
            continuous_ticks,
        }
    }
}

/// The Windows reads: the boot GUID from
/// `NtQuerySystemInformation(SystemBootEnvironmentInformation)` and `GetTickCount64` through
/// `winsafe`'s safe wrapper, returned raw for `parse_windows_clock`.
// SAFETY (module-wide): the only `unsafe` is the documented NT query in `sample`.
#[cfg(windows)]
#[allow(unsafe_code)]
mod windows {
    use std::ffi::c_void;

    use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;

    use super::WindowsClockSample;

    /// `SYSTEM_INFORMATION_CLASS::SystemBootEnvironmentInformation`.
    const SYSTEM_BOOT_ENVIRONMENT_INFORMATION: i32 = 90;
    /// `sizeof(SYSTEM_BOOT_ENVIRONMENT_INFORMATION)`: a GUID, a `FIRMWARE_TYPE` and a `u64`.
    const BOOT_ENVIRONMENT_LEN: u32 = 32;

    /// The query buffer, aligned like the 8-byte-aligned struct the kernel fills in.
    #[repr(C, align(8))]
    struct BootEnvironment([u8; 32]);

    const _: () = assert!(size_of::<BootEnvironment>() == BOOT_ENVIRONMENT_LEN as usize);

    pub(super) fn sample() -> WindowsClockSample {
        let mut environment = BootEnvironment([0; 32]);
        let mut returned = 0_u32;
        // SAFETY: `environment` is writable for the `BOOT_ENVIRONMENT_LEN` bytes passed and
        // `returned` is a live out pointer.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_BOOT_ENVIRONMENT_INFORMATION,
                environment.0.as_mut_ptr().cast::<c_void>(),
                BOOT_ENVIRONMENT_LEN,
                &mut returned,
            )
        };
        WindowsClockSample {
            status,
            returned,
            boot_environment: environment.0,
            tick_count_ms: winsafe::GetTickCount64(),
        }
    }
}
