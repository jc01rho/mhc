//! omo `packages/account-core/src/account-home.ts`: where every process of one OS user
//! meets on one credential lock (#12978) — the OS user record's home when it can hold the
//! lock, otherwise `$HOME` with one warning.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// What the OS says about the user running this process; tests pass their own (#12978).
pub trait PlatformFacts {
    /// `process.platform`: "linux", "darwin", "win32", or another value.
    fn os(&self) -> &'static str;
    fn uid(&self) -> Option<u32>;
    fn env_var(&self, key: &str) -> Option<String>;
    fn read_file(&self, path: &str) -> std::io::Result<String>;
    fn is_file(&self, path: &str) -> bool;
    /// Always called with an absolute executable path, never a bare name a search could
    /// resolve.
    fn run(&self, command: &str, args: &[&str]) -> std::io::Result<String>;
}

/// What the default lock home is chosen from. Tests and fixtures pass their own; there is
/// no environment override (#12978).
pub trait AccountFacts: Send + Sync {
    /// The home the OS user record names, independent of `$HOME`/`%USERPROFILE%`;
    /// `None` when the OS cannot say.
    fn record_home(&self) -> Option<String>;
    /// `$HOME` or `%USERPROFILE%`: the lock home before #12978, and the fallback when the
    /// record's home cannot hold the lock.
    fn homedir(&self) -> String;
    /// Creates the lock directory and proves it writable, or throws.
    fn prepare_lock_directory(&self, directory: &Path) -> std::io::Result<()>;
    fn warn(&self, message: &str);
}

pub fn lock_directory_in(home: &str) -> PathBuf {
    Path::new(home).join(".omo").join("session-locks")
}

/// The OS user record's home. The credential item belongs to the OS user (the Secret
/// Service on the session bus, the login Keychain, Credential Manager), not to `$HOME`.
pub fn user_record_home(facts: &dyn PlatformFacts) -> Option<String> {
    match facts.os() {
        "linux" => passwd_home(facts),
        "darwin" => darwin_home(facts),
        "win32" => windows_profile(facts),
        _ => None,
    }
    .filter(|home| Path::new(home).is_absolute())
}

fn passwd_home(facts: &dyn PlatformFacts) -> Option<String> {
    let uid = facts.uid()?.to_string();
    let passwd = facts.read_file("/etc/passwd").ok()?;
    let home = passwd
        .lines()
        .map(|line| line.split(':').collect::<Vec<_>>())
        .find(|fields| fields.len() > 5 && fields[2] == uid)?
        .get(5)?
        .to_string();
    Some(home)
}

/// `id -P` prints the real uid's record in master.passwd form, looked up through Open
/// Directory, never from `$HOME`.
fn darwin_home(facts: &dyn PlatformFacts) -> Option<String> {
    let out = facts.run("/usr/bin/id", &["-P"]).ok()?;
    let fields: Vec<&str> = out.trim().split(':').collect();
    if let Some(uid) = facts.uid()
        && fields.get(2).copied() != Some(uid.to_string()).as_deref()
    {
        return None;
    }
    fields.get(8).map(|s| s.to_string())
}

/// The profile directory the registry records for the token's SID; `%USERPROFILE%` only
/// defaults to it.
#[cfg(target_os = "windows")]
fn windows_profile(facts: &dyn PlatformFacts) -> Option<String> {
    let whoami = system32_tool(facts, "whoami.exe")?;
    let reg = system32_tool(facts, "reg.exe")?;
    let out = facts.run(&whoami, &["/user", "/fo", "csv", "/nh"]).ok()?;
    let sid = regex::Regex::new(r"S-1-[0-9-]+")
        .ok()?
        .find(&out)?
        .as_str()
        .to_string();
    let key = format!("HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\{sid}");
    let out = facts
        .run(&reg, &["query", &key, "/v", "ProfileImagePath"])
        .ok()?;
    let value = regex::Regex::new(r"ProfileImagePath\s+REG_(?:EXPAND_)?SZ\s+(.+)")
        .ok()?
        .captures(&out)?
        .get(1)?
        .as_str()
        .trim()
        .to_string();
    let home = expand_percent_vars(&value, facts);
    if home.contains('%') {
        return None;
    }
    Some(home)
}

#[cfg(not(target_os = "windows"))]
fn windows_profile(_facts: &dyn PlatformFacts) -> Option<String> {
    None
}

#[cfg(target_os = "windows")]
fn expand_percent_vars(value: &str, facts: &dyn PlatformFacts) -> String {
    let re = regex::Regex::new("%([^%]+)%").expect("static regex");
    re.replace_all(value, |caps: &regex::Captures<'_>| {
        facts
            .env_var(&caps[1])
            .unwrap_or_else(|| caps[0].to_string())
    })
    .into_owned()
}

/// Windows searches the current directory before PATH for a bare command name, so only the
/// copy in `%SystemRoot%\System32` runs, and only when SystemRoot is a drive-absolute path
/// without `..` and the tool exists there.
#[cfg(target_os = "windows")]
fn system32_tool(facts: &dyn PlatformFacts, name: &str) -> Option<String> {
    let root = facts.env_var("SystemRoot")?;
    if !regex::Regex::new(r"^[A-Za-z]:[\\/]")
        .expect("static regex")
        .is_match(&root)
    {
        return None;
    }
    if root.split(['\\', '/']).any(|part| part == "..") {
        return None;
    }
    let tool = Path::new(&root).join("System32").join(name);
    if facts.is_file(&tool.to_string_lossy()) {
        Some(tool.to_string_lossy().into_owned())
    } else {
        None
    }
}

/// The record's home when it can hold the lock; otherwise today's homedir() with one
/// warning, so a read-only or missing account home never fails a sign-in because of where
/// the lock lives.
pub fn choose_lock_home(facts: &dyn AccountFacts) -> String {
    let home = facts.homedir();
    let Some(record) = facts.record_home() else {
        return home;
    };
    if record == home {
        return home;
    }
    match facts.prepare_lock_directory(&lock_directory_in(&record)) {
        Ok(()) => record,
        Err(err) => {
            let reason = err
                .raw_os_error()
                .map(|c| c.to_string())
                .unwrap_or_else(|| err.to_string());
            facts.warn(&format!(
                "omo: the account home {record} cannot hold the credential lock ({reason}); using {home}. A process started with another HOME may refresh the same sign-in at the same time (#12978)."
            ));
            home
        }
    }
}

/// The system platform facts.
pub struct SystemPlatformFacts;

impl PlatformFacts for SystemPlatformFacts {
    fn os(&self) -> &'static str {
        match std::env::consts::OS {
            "macos" => "darwin",
            "windows" => "win32",
            other => other,
        }
    }

    fn uid(&self) -> Option<u32> {
        std::process::Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .and_then(|out| String::from_utf8_lossy(&out.stdout).trim().parse().ok())
    }

    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn read_file(&self, path: &str) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn is_file(&self, path: &str) -> bool {
        std::fs::metadata(path)
            .map(|m| m.is_file())
            .unwrap_or(false)
    }

    fn run(&self, command: &str, args: &[&str]) -> std::io::Result<String> {
        let out = std::process::Command::new(command)
            .args(args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .output()?;
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

/// The system account facts.
pub struct SystemAccountFacts;

impl AccountFacts for SystemAccountFacts {
    fn record_home(&self) -> Option<String> {
        user_record_home(&SystemPlatformFacts)
    }

    fn homedir(&self) -> String {
        std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .unwrap_or_default()
    }

    fn prepare_lock_directory(&self, directory: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(directory)?;
        }
        #[cfg(not(unix))]
        {
            std::fs::create_dir_all(directory)?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(directory)?.permissions();
            perms.set_mode(0o700);
            std::fs::set_permissions(directory, perms)?;
        }
        // Prove writable.
        let probe = directory.join(".write-probe");
        std::fs::write(&probe, b"")?;
        std::fs::remove_file(&probe)?;
        Ok(())
    }

    fn warn(&self, message: &str) {
        eprintln!("{message}");
    }
}

/// Names the lock home of a CLI child a test starts; read only in a process whose
/// credential store is a test stand-in.
pub const TEST_LOCK_HOME_ENV: &str = "OMO_TEST_CREDENTIAL_LOCK_HOME";

static TEST_SECRETS_MARKED: AtomicBool = AtomicBool::new(false);

/// The `Bun.secrets` stand-in marker: a production process never has it and ignores the
/// variable, so an override cannot put two processes of one OS user on different locks
/// (#12978).
#[doc(hidden)]
pub fn set_test_secrets_marked(marked: bool) {
    TEST_SECRETS_MARKED.store(marked, Ordering::Relaxed);
}

/// The lock home a test hands to the real CLI it starts as a child, honored only when the
/// process carries the test stand-in marker.
pub fn test_lock_home(env: &dyn Fn(&str) -> Option<String>, marked: bool) -> Option<String> {
    let home = env(TEST_LOCK_HOME_ENV)?;
    if !Path::new(&home).is_absolute() {
        return None;
    }
    if marked { Some(home) } else { None }
}

static FACTS: Mutex<Option<Arc<dyn AccountFacts>>> = Mutex::new(None);
static CHOSEN: Mutex<Option<String>> = Mutex::new(None);

fn facts() -> Arc<dyn AccountFacts> {
    FACTS
        .lock()
        .expect("facts mutex")
        .clone()
        .unwrap_or_else(|| Arc::new(SystemAccountFacts))
}

/// Where every process of this OS user meets on one credential lock, chosen once per
/// process (#12978).
pub fn account_home() -> String {
    let mut chosen = CHOSEN.lock().expect("chosen mutex");
    chosen
        .get_or_insert_with(|| {
            test_lock_home(
                &|k| std::env::var(k).ok(),
                TEST_SECRETS_MARKED.load(Ordering::Relaxed),
            )
            .unwrap_or_else(|| choose_lock_home(&*facts()))
        })
        .clone()
}

/// Test preloads and fixtures only; returns the facts it replaced.
#[doc(hidden)]
pub fn use_account_facts(next: Arc<dyn AccountFacts>) -> Option<Arc<dyn AccountFacts>> {
    let previous = FACTS.lock().expect("facts mutex").replace(next);
    *CHOSEN.lock().expect("chosen mutex") = None;
    previous
}
