//! omo `packages/account-core/src/browser.ts`: open the sign-in URL in the person's browser
//! with an allowlisted environment, or report that no browser can open here.

use std::collections::BTreeMap;
use std::process::Command;
use std::time::Duration;

use crate::bounded_command::run_bounded;

/// The only variables the browser launcher inherits.
pub const BROWSER_ENV_KEYS: [&str; 10] = [
    "PATH",
    "Path",
    "HOME",
    "USERPROFILE",
    "SystemRoot",
    "WINDIR",
    "DISPLAY",
    "WAYLAND_DISPLAY",
    "XDG_RUNTIME_DIR",
    "DBUS_SESSION_BUS_ADDRESS",
];

/// Runs `file args` with exactly `env`; true when it exited successfully.
pub type BrowserExec<'a> = &'a dyn Fn(&str, &[&str], &BTreeMap<String, String>) -> bool;

pub fn system_browser_exec(file: &str, args: &[&str], env: &BTreeMap<String, String>) -> bool {
    let mut command = Command::new(file);
    command.args(args).env_clear().envs(env);
    run_bounded(&mut command, Duration::from_secs(10)).is_some_and(|(status, _)| status.success())
}

/// Recorded divergence: upstream runs the bare name `rundll32.exe`, which Windows looks up in
/// the working directory first. A drive-absolute `SystemRoot` without `..` pins it to
/// `System32`; without one the bare name stays, as upstream.
fn windows_rundll32(system_root: Option<&str>) -> String {
    match system_root {
        Some(root)
            if root.len() >= 3
                && root.as_bytes()[0].is_ascii_alphabetic()
                && root[1..].starts_with(':')
                && root[2..].starts_with(['\\', '/'])
                && !root.split(['\\', '/']).any(|part| part == "..") =>
        {
            format!(
                "{}\\System32\\rundll32.exe",
                root.trim_end_matches(['\\', '/']).replace('/', "\\")
            )
        }
        _ => "rundll32.exe".to_owned(),
    }
}

/// Recorded hardening over upstream: only an `http(s)` URL of visible ASCII reaches the
/// launcher, so no `file://`, UNC path, other URI handler or `-`-led argument is opened.
fn is_browser_url(url: &str) -> bool {
    (url.starts_with("https://") || url.starts_with("http://"))
        && url.bytes().all(|b| b.is_ascii_graphic())
}

/// `platform` is Node's `process.platform` ("darwin", "win32", "linux", ...).
pub fn open_sign_in_browser(
    url: &str,
    execute: BrowserExec<'_>,
    platform: &str,
    environment: &dyn Fn(&str) -> Option<String>,
) -> bool {
    if !is_browser_url(url) {
        return false;
    }
    let env: BTreeMap<String, String> = BROWSER_ENV_KEYS
        .iter()
        .filter_map(|key| environment(key).map(|value| ((*key).to_owned(), value)))
        .collect();
    let has_display = env.get("DISPLAY").is_some_and(|v| !v.is_empty())
        || env.get("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
    match platform {
        "darwin" => execute("/usr/bin/open", &[url], &env),
        "win32" => execute(
            &windows_rundll32(env.get("SystemRoot").map(String::as_str)),
            &["url.dll,FileProtocolHandler", url],
            &env,
        ),
        "linux" if has_display => execute("xdg-open", &[url], &env),
        _ => false,
    }
}
