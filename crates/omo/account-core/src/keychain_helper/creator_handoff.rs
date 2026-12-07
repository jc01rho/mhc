//! omo packages/account-core/src/keychain-helper/creator-handoff.ts: addendum change 1 (rows 7, 8),
//! asking the side that created the item to move it to the helper before the one dialog.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use super::runtime_capabilities::runtime_declares_keychain_handoff;
use super::signature::{KEYCHAIN_HELPER_REQUIREMENT, verify_with_security_framework};

const DEVELOPER_ID_TEAM: &str = "anchor apple generic and certificate 1[field.1.2.840.113635.100.6.2.6] and certificate leaf[field.1.2.840.113635.100.6.1.13] and certificate leaf[subject.OU] = \"523JNR86LZ\"";

/// `identifier "com.mengmota.omo-desktop-runtime"` plus the team anchor.
#[must_use]
pub fn desktop_runtime_requirement() -> String {
    format!("identifier \"com.mengmota.omo-desktop-runtime\" and {DEVELOPER_ID_TEAM}")
}

/// The app bundle as a whole: any Developer ID signature of our team, with every nested piece sealed
/// (`--deep --strict`).
pub const DESKTOP_APP_REQUIREMENT: &str = DEVELOPER_ID_TEAM;

/// Set in the creator's environment: that process never hands off in turn and never shows a keychain
/// dialog.
pub const HANDOFF_ENV: &str = "OMO_KEYCHAIN_HANDOFF";

/// The desktop gives `omo account token` the same deadline (apps/desktop/src/account/omoAccountProcess.ts).
pub const HANDOFF_DEADLINE_MS: u64 = 45_000;

/// One desktop install: its app bundle and the runtime inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopRuntime {
    pub app: String,
    pub runtime: String,
}

fn posix_join(parts: &[&str]) -> String {
    let mut out = String::new();
    for part in parts {
        if part.is_empty() {
            continue;
        }
        if out.is_empty() {
            out.push_str(part);
        } else if out.ends_with('/') {
            out.push_str(part.trim_start_matches('/'));
        } else {
            out.push('/');
            out.push_str(part.trim_start_matches('/'));
        }
    }
    out
}

/// The desktop app's macOS install locations, joined with POSIX separators on every host.
#[must_use]
pub fn desktop_runtime_candidates(home: &str, arch: &str) -> Vec<DesktopRuntime> {
    let runtime_arch = if arch == "arm64" { "arm64" } else { "x64" };
    [
        "/Applications/OmO.app".to_string(),
        posix_join(&[home, "Applications", "OmO.app"]),
    ]
    .into_iter()
    .map(|app| DesktopRuntime {
        runtime: posix_join(&[
            &app,
            "Contents",
            "Resources",
            "omo-runtime",
            &format!("darwin-{runtime_arch}"),
            "omo",
        ]),
        app,
    })
    .collect()
}

/// Whether an app bundle carries a valid signature for `requirement`.
pub type BundleCheck = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;
/// Checked right before the runtime runs.
pub type RuntimeCheck = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;
/// Whether a bundle declares the hand-off this build expects.
pub type HandOffClaim = Arc<dyn Fn(&Path) -> bool + Send + Sync>;

/// `/usr/bin/codesign --verify --deep --strict -R=<requirement> <app>`.
#[must_use]
pub fn verify_bundle(app: &str, requirement: &str) -> bool {
    Command::new("/usr/bin/codesign")
        .args([
            "--verify",
            "--deep",
            "--strict",
            &format!("-R={requirement}"),
            app,
        ])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Runs the creator's runtime; `None` when it had to be killed at the deadline.
pub type HandOffRunner =
    Arc<dyn Fn(&str, &[String], &[(String, String)], u64) -> Option<i32> + Send + Sync>;

/// Runs the runtime inside its bundle with a deadline; a signal surfaces as 128 + signal, never 0.
#[must_use]
pub fn run_bounded(
    path: &str,
    args: &[String],
    env: &[(String, String)],
    deadline_ms: u64,
) -> Option<i32> {
    let mut command = Command::new(path);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear();
    for (key, value) in env {
        command.env(key, value);
    }
    if let Some(directory) = Path::new(path).parent() {
        command.current_dir(directory);
    }
    let Ok(mut child) = command.spawn() else {
        return Some(1);
    };
    let deadline = Instant::now() + Duration::from_millis(deadline_ms);
    loop {
        match child.try_wait() {
            // A child killed by a signal has no exit code; the shell convention (and the doc comment
            // above) is 128 + signal, never 0.
            Ok(Some(status)) => return Some(exit_code(status)),
            Ok(None) => {}
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return Some(1);
            }
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `code()`, or `128 + signal` when the child was killed, as a shell reports it.
fn exit_code(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt as _;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

/// What a hand-off needs; a test substitutes every entry point.
#[derive(Clone)]
pub struct CreatorHandOffOptions {
    pub candidates: Vec<DesktopRuntime>,
    pub origin: Option<String>,
    pub home: Option<String>,
    pub handoff_mark: Option<String>,
    pub self_path: String,
    pub check_runtime: Option<RuntimeCheck>,
    pub check_bundle: Option<BundleCheck>,
    pub declares_hand_off: Option<HandOffClaim>,
    pub run: Option<HandOffRunner>,
}

/// Addendum change 1 (rows 7, 8): before the one dialog, ask the side that created the item to move
/// it to the helper.
///
/// The runtime is run from inside its app bundle, never from a copy: it finds its own keychain helper
/// next to itself, which is what lets it migrate. So the whole bundle is verified
/// (`codesign --deep --strict` against our team) and the runtime against its designated requirement
/// immediately before the spawn. True only when a verified creator exited cleanly; a missing app, a
/// failed check, a failed spawn or a non-zero exit is false, and the caller shows its dialog.
pub fn create_creator_hand_off(options: CreatorHandOffOptions) -> impl Fn() -> bool + Send + Sync {
    move || {
        if options.handoff_mark.as_deref() == Some("1") {
            return false;
        }
        let check_runtime = options.check_runtime.clone().unwrap_or_else(|| {
            Arc::new(|path: &str, requirement: &str| {
                verify_with_security_framework(path, requirement)
            })
        });
        let check_bundle = options.check_bundle.clone().unwrap_or_else(|| {
            Arc::new(|app: &str, requirement: &str| verify_bundle(app, requirement))
        });
        let declares_hand_off = options.declares_hand_off.clone().unwrap_or_else(|| {
            Arc::new(|runtime: &Path| runtime_declares_keychain_handoff(runtime))
        });
        let requirement = desktop_runtime_requirement();
        for DesktopRuntime { app, runtime } in &options.candidates {
            if *runtime == options.self_path || !Path::new(runtime).is_file() {
                continue;
            }
            // RULING-74: only a runtime that declares the hand-off contract itself (its capability file,
            // inside the sealed bundle) is asked; an already-shipped runtime would ignore the marker and
            // show its own dialog.
            let verified = check_bundle(app, DESKTOP_APP_REQUIREMENT)
                && check_runtime(runtime, &requirement)
                && declares_hand_off(Path::new(runtime));
            if !verified {
                continue;
            }
            let mut env = vec![(HANDOFF_ENV.to_string(), "1".to_string())];
            if let Some(home) = &options.home {
                env.push(("HOME".to_string(), home.clone()));
            }
            if let Some(origin) = &options.origin {
                env.push(("OMO_SERVICE_API_URL".to_string(), origin.clone()));
            }
            let args = vec!["account".to_string(), "token".to_string()];
            let ran = match &options.run {
                Some(run) => run(runtime, &args, &env, HANDOFF_DEADLINE_MS),
                None => run_bounded(runtime, &args, &env, HANDOFF_DEADLINE_MS),
            };
            return ran == Some(0);
        }
        false
    }
}

/// The requirement the creator runtime is checked against, for a caller that logs it.
#[must_use]
pub fn runtime_requirement() -> &'static str {
    KEYCHAIN_HELPER_REQUIREMENT
}

/// The same runtime list from the process's own environment.
#[must_use]
pub fn process_desktop_runtime_candidates() -> Vec<DesktopRuntime> {
    let home = std::env::var("HOME").unwrap_or_default();
    let arch = std::env::consts::ARCH;
    desktop_runtime_candidates(&home, arch)
}

/// A path a test or a caller keeps for the log.
#[must_use]
pub fn runtime_path(runtime: &DesktopRuntime) -> PathBuf {
    PathBuf::from(&runtime.runtime)
}
