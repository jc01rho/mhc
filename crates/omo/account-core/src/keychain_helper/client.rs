//! omo `packages/account-core/src/keychain-helper/client.ts`: the helper protocol and the one
//! spawn pad every call goes through.

use std::fmt;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize};

/// Every verb the helper answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HelperVerb {
    Read,
    Approve,
    Write,
    Stage,
    Retire,
    Promote,
    Remove,
    StoreCreate,
    StoreActivate,
    StoreDeactivate,
    StoreErase,
}

/// Which keychain a call reaches (#13116 design r2): absent is the login keychain (refused while
/// OmO's own keychain is active), `Omo` is OmO's own keychain while active, `OmoMigrate` and
/// `Login` are the enable/disable copy steps only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HelperStore {
    Omo,
    OmoMigrate,
    Login,
}

/// One helper request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HelperCall {
    pub verb: HelperVerb,
    pub account: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub store: Option<HelperStore>,
}

impl HelperCall {
    pub fn new(verb: HelperVerb, account: impl Into<String>) -> Self {
        Self {
            verb,
            account: account.into(),
            value: None,
            store: None,
        }
    }

    pub const fn with_value(mut self, value: impl Into<String>) -> Self {
        self.value = Some(value.into());
        self
    }

    pub const fn with_store(mut self, store: HelperStore) -> Self {
        self.store = Some(store);
        self
    }

    /// `MUTATING`: only these verbs take the session lock before the helper runs.
    #[must_use]
    pub const fn mutates(&self) -> bool {
        matches!(
            self.verb,
            HelperVerb::Write
                | HelperVerb::Stage
                | HelperVerb::Retire
                | HelperVerb::Promote
                | HelperVerb::Remove
                | HelperVerb::StoreCreate
                | HelperVerb::StoreActivate
                | HelperVerb::StoreDeactivate
                | HelperVerb::StoreErase
        )
    }
}

/// The `partition` field's four values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Partition {
    Ours,
    Other,
    None,
    Unknown,
}

/// The `error` field's closed set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HelperError {
    Locked,
    Store,
    NotOwned,
    Exists,
    Missing,
    Denied,
    Refused,
    Acl,
    StoreRefused,
}

/// Which of `<A>`, `<A>.staging` and the retired slot exist. `oldSlots` is absent from helpers
/// released before the eight-slot retire (v5.1.52 to v5.1.60): their one slot is `.old`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HelperPresent {
    pub staging: bool,
    pub old: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_slots: Option<Vec<u8>>,
}

/// Slot numbers are `int 0..=7` in the upstream schema; a reply outside that is not a reply.
fn slot_in_range<'de, D>(deserializer: D) -> Result<Option<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Option::<i64>::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(slot) if (0..=7).contains(&slot) => {
            Ok(Some(u8::try_from(slot).map_err(serde::de::Error::custom)?))
        }
        Some(slot) => Err(serde::de::Error::custom(format!(
            "slot {slot} is outside 0..=7"
        ))),
    }
}

/// A helper reply. Every field is optional and no other field is accepted, as upstream's
/// `helperReplySchema` is `.partial().strict()`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HelperReply {
    pub owned: Option<bool>,
    pub value: Option<String>,
    pub marker: Option<bool>,
    pub cdat: Option<f64>,
    pub mdat: Option<f64>,
    pub partition: Option<Partition>,
    pub present: Option<HelperPresent>,
    pub missing: Option<bool>,
    pub recover: Option<bool>,
    pub ok: Option<bool>,
    pub created: Option<bool>,
    pub skipped: Option<bool>,
    #[serde(
        default,
        deserialize_with = "slot_in_range",
        skip_serializing_if = "Option::is_none"
    )]
    pub slot: Option<u8>,
    pub error: Option<HelperError>,
    pub reason: Option<String>,
    pub status: Option<f64>,
}

impl HelperReply {
    pub fn is_ok(&self) -> bool {
        self.ok == Some(true)
    }
}

/// The one error type of this port: a helper that did not answer what the protocol says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelperProtocolError(pub String);

impl fmt::Display for HelperProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HelperProtocolError {}

/// The session-lock lease of team-core (`with_lock`'s callback argument), narrowed to what a
/// helper call needs: the lock is handed to the helper's pid and taken back before its stdin
/// closes, so no other writer can enter until the native call has landed (design 3.6, R2).
pub trait HelperLease {
    fn hand_over(&self, pid: u32) -> Result<(), String>;
    fn restore(&self) -> Result<(), String>;
}

/// One spawned helper process, as the protocol needs it: a pid for the lease, one line in, one line
/// back, and a close.
pub trait HelperProcess {
    fn pid(&self) -> u32;
    fn send(&mut self, line: &str) -> std::io::Result<()>;
    fn reply(&mut self) -> std::io::Result<Option<String>>;
    fn close(&mut self);
}

/// The seam a test replaces with a scripted process.
pub trait HelperSpawner {
    fn spawn(&self, path: &Path) -> Result<Box<dyn HelperProcess>, HelperProtocolError>;
}

/// A real helper: its own POSIX session (`process_group(0)`), so a signal aimed at the client's
/// process group never reaches it, and a client killed mid-call leaves the helper to finish its
/// native call, read EOF and exit (design 2, 3.6 R2).
pub struct DetachedHelper {
    pid: u32,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    child: Child,
}

impl HelperProcess for DetachedHelper {
    fn pid(&self) -> u32 {
        self.pid
    }

    fn send(&mut self, line: &str) -> std::io::Result<()> {
        self.stdin.write_all(line.as_bytes())?;
        self.stdin.flush()
    }

    fn reply(&mut self) -> std::io::Result<Option<String>> {
        let mut line = String::new();
        if self.stdout.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        let line = line.strip_suffix('\n').unwrap_or(&line);
        Ok(Some(line.to_string()))
    }

    fn close(&mut self) {
        let _ = self.child.wait();
    }
}

/// Upstream's `spawnDetachedHelper`.
pub struct DetachedSpawner;

impl HelperSpawner for DetachedSpawner {
    fn spawn(&self, path: &Path) -> Result<Box<dyn HelperProcess>, HelperProtocolError> {
        let mut command = Command::new(path);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .env_clear();
        if let Some(home) = std::env::var_os("HOME") {
            command.env("HOME", home);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        let mut child = command
            .spawn()
            .map_err(|_| HelperProtocolError("The keychain helper did not start.".to_string()))?;
        let pid = child.id();
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| HelperProtocolError("The keychain helper did not start.".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| HelperProtocolError("The keychain helper did not start.".to_string()))?;
        Ok(Box::new(DetachedHelper {
            pid,
            stdin,
            stdout: BufReader::new(stdout),
            child,
        }))
    }
}

/// One helper process per call. A mutating call runs only under the session lock; `restore`
/// failing means the caller's section must stop.
pub fn call_helper(
    path: &Path,
    call: &HelperCall,
    lease: Option<&dyn HelperLease>,
    spawn: &dyn HelperSpawner,
) -> Result<HelperReply, HelperProtocolError> {
    let verb = call.verb;
    let verb_name = serde_json::to_value(verb).map_or_else(
        |_| String::new(),
        |v| v.as_str().unwrap_or_default().to_string(),
    );
    if call.mutates() && lease.is_none() {
        return Err(HelperProtocolError(format!(
            "The {verb_name} helper call needs the session lock."
        )));
    }
    let mut helper = spawn.spawn(path)?;
    let mut handed_over = false;
    let outcome = (|| -> Result<HelperReply, HelperProtocolError> {
        if call.mutates()
            && let Some(lease) = lease
        {
            lease.hand_over(helper.pid()).map_err(|error| {
                HelperProtocolError(format!(
                    "The session lock could not be handed to the keychain helper: {error}"
                ))
            })?;
            handed_over = true;
        }
        let request = serde_json::json!({
            "v": 1,
            "verb": verb,
            "account": call.account,
        });
        let mut request = request;
        if let Some(value) = &call.value {
            request["value"] = serde_json::Value::String(value.clone());
        }
        if let Some(store) = call.store {
            request["store"] = serde_json::to_value(store)
                .map_err(|error| HelperProtocolError(error.to_string()))?;
        }
        helper
            .send(&format!("{request}\n"))
            .map_err(|error| HelperProtocolError(error.to_string()))?;
        let line = helper
            .reply()
            .map_err(|error| HelperProtocolError(error.to_string()))?;
        if handed_over {
            handed_over = false;
            if let Some(lease) = lease {
                lease.restore().map_err(|error| {
                    HelperProtocolError(format!("The session lock could not be restored: {error}"))
                })?;
            }
        }
        let line = line.ok_or_else(|| {
            HelperProtocolError(format!(
                "The keychain helper exited without answering {verb_name}."
            ))
        })?;
        let parsed: serde_json::Value = serde_json::from_str(&line).map_err(|_| {
            HelperProtocolError(format!(
                "The keychain helper sent a {verb_name} reply that is not JSON."
            ))
        })?;
        serde_json::from_value::<HelperReply>(parsed).map_err(|_| {
            HelperProtocolError(format!(
                "The keychain helper sent an unexpected {verb_name} reply."
            ))
        })
    })();
    if let Err(error) = &outcome
        && handed_over
        && let Some(lease) = lease
    {
        let message = match lease.restore() {
            Ok(()) => error.0.clone(),
            Err(restore) => format!(
                "The {verb_name} helper call failed and the session lock could not be restored: {}; {restore}",
                error.0
            ),
        };
        helper.close();
        return Err(HelperProtocolError(message));
    }
    helper.close();
    outcome
}
