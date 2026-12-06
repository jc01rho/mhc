//! omo `packages/account-core/src/device-name.ts`: the machine name a device registers
//! under (#14044) — no "omo CLI on" prefix, and macOS's `.local` mDNS suffix is not part of
//! the name.

use std::process::Command;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::bounded_command::run_bounded;

use crate::protocol::{Platform, SignInError};

/// The fallback when the machine name cleans down to nothing.
pub const UNNAMED: &str = "unnamed-machine";

/// The labels every CLI and every desktop device was registered under before #14044.
const LEGACY_PREFIXES: [&str; 2] = ["omo CLI on ", "OmO Desktop on "];

/// Characters stripped from a host name before it becomes a device name: control
/// characters, line/paragraph separators, format characters, and the Hangul filler code
/// points (`\u3164`, `\u115F`, `\u1160`, `\uFFA0`).
fn forbidden() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"[\p{Cc}\p{Zl}\p{Zp}\p{Cf}\u{3164}\u{115F}\u{1160}\u{FFA0}]")
            .expect("static regex")
    });
    &RE
}

/// `os.hostname()`: the kernel host name. Linux reads it from `/proc`, Windows from
/// `COMPUTERNAME`, and other Unix hosts run the absolute `/bin/hostname` (never a bare name
/// a `PATH` or working-directory search could resolve); only a successful run counts.
fn hostname() -> String {
    let kernel = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty());
    let windows = || {
        cfg!(windows)
            .then(|| std::env::var("COMPUTERNAME").ok())
            .flatten()
            .filter(|name| !name.is_empty())
    };
    kernel
        .or_else(windows)
        .or_else(|| {
            if cfg!(windows) {
                return None;
            }
            run_bounded(&mut Command::new("/bin/hostname"), Duration::from_secs(2))
                .filter(|(status, _)| status.success())
                .map(|(_, out)| out.trim().to_owned())
                .filter(|name| !name.is_empty())
        })
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_default()
}

/// macOS's kernel hostname can be a reverse-DNS name (a tailnet FQDN); `LocalHostName` is
/// the machine's own name, the one the desktop registers under too (omo-desktop-app#7942),
/// so one Mac running both names one device.
fn machine_host() -> String {
    #[cfg(target_os = "macos")]
    if let Some(local) = scutil_local_host_name() {
        return local;
    }
    hostname()
}

/// `/usr/sbin/scutil --get LocalHostName`, bounded to 2s like the TS `execFileSync` timeout;
/// the child is killed when the bound expires.
#[cfg(target_os = "macos")]
fn scutil_local_host_name() -> Option<String> {
    let (status, out) = run_bounded(
        Command::new("/usr/sbin/scutil").args(["--get", "LocalHostName"]),
        Duration::from_millis(2_000),
    )?;
    let local = out.trim();
    (status.success() && !local.is_empty()).then(|| local.to_owned())
}

/// The device name for `host` (default: the machine's own name): forbidden characters
/// stripped, `.local` suffix removed, bounded to 64 chars, never empty.
pub fn device_name(host: &str) -> String {
    let clean = forbidden().replace_all(host, "");
    let clean = clean.trim();
    let clean = strip_local_suffix(clean);
    let bounded: String = clean.chars().take(64).collect();
    let bounded = bounded.trim();
    if bounded.is_empty() {
        UNNAMED.to_string()
    } else {
        bounded.to_string()
    }
}

/// Case-insensitive `.local` suffix removal (`/\.local$/i`).
fn strip_local_suffix(name: &str) -> &str {
    const SUFFIX: &str = ".local";
    match name.len().checked_sub(SUFFIX.len()) {
        Some(cut)
            if name
                .get(cut..)
                .is_some_and(|tail| tail.eq_ignore_ascii_case(SUFFIX)) =>
        {
            &name[..cut]
        }
        _ => name,
    }
}

/// Whether omo generated this device name itself (#13651): a pre-#14044
/// `omo CLI on <host>` or `OmO Desktop on <host>` label, the unnamed fallback, or the name
/// built from the kernel hostname a Mac registered under before LocalHostName. Any other
/// name is one the person chose, and omo never replaces it.
pub fn is_generated_device_name(name: &str) -> bool {
    LEGACY_PREFIXES.iter().any(|p| name.starts_with(p))
        || name == UNNAMED
        || name == device_name(&hostname())
}

/// `devicePlatform()`: the platform this machine signs in as.
pub fn device_platform() -> Result<Platform, SignInError> {
    if cfg!(target_os = "macos") {
        Ok(Platform::Macos)
    } else if cfg!(target_os = "linux") {
        Ok(Platform::Linux)
    } else if cfg!(target_os = "windows") {
        Ok(Platform::Windows)
    } else {
        Err(SignInError::new(
            "This platform is not supported for OmO sign-in.",
            false,
        ))
    }
}

/// The machine's own name, resolved the way `deviceName()` defaults to.
pub fn machine_device_name() -> String {
    device_name(&machine_host())
}
