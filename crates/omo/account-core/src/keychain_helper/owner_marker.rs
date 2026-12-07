//! omo packages/account-core/src/keychain-helper/owner-marker.ts: whether <A> carries the helper's
//! `omo-owner/1` marker, read WITHOUT the helper.

use std::process::{Command, Stdio};

use regex::Regex;
use std::sync::LazyLock;

/// What a marker probe answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerVerdict {
    HelperOwned,
    Other,
    Absent,
    Unknown,
}

/// The marker attribute line, as upstream's /^\s*"gena"<blob>="omo-owner\/1"\s*$/m reads it.
fn marker_line() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?m)^\s*"gena"<blob>="omo-owner/1"\s*$"#).expect("static regex")
    });
    &RE
}

/// `security find-generic-password` answers `44` for an item that does not exist.
pub const ITEM_NOT_FOUND: i32 = 44;

/// Addendum row 9b: whether `<A>` carries the helper's `omo-owner/1` marker, from an attribute-only
/// `security find-generic-password` lookup. It never passes `-w`/`-g`, so the secret is never read
/// and no dialog can appear (attribute reads are silent for any identity, design 8 m2).
pub fn probe_owner_marker(service: &str, account: &str, keychain: Option<&str>) -> MarkerVerdict {
    let mut args = vec![
        "find-generic-password".to_string(),
        "-s".to_string(),
        service.to_string(),
        "-a".to_string(),
        account.to_string(),
    ];
    if let Some(keychain) = keychain {
        args.push(keychain.to_string());
    }
    let mut command = Command::new("/usr/bin/security");
    command
        .args(&args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_clear();
    if let Some(home) = std::env::var_os("HOME") {
        command.env("HOME", home);
    }
    let Ok(output) = command.output() else {
        return MarkerVerdict::Unknown;
    };
    marker_verdict(
        &String::from_utf8_lossy(&output.stdout),
        output.status.code(),
    )
}

/// The verdict for one `security` answer: the exit code decides first, the attribute line second.
#[must_use]
pub fn marker_verdict(stdout: &str, code: Option<i32>) -> MarkerVerdict {
    if code == Some(ITEM_NOT_FOUND) {
        return MarkerVerdict::Absent;
    }
    if code != Some(0) {
        return MarkerVerdict::Unknown;
    }
    if marker_line().is_match(stdout) {
        MarkerVerdict::HelperOwned
    } else {
        MarkerVerdict::Other
    }
}
