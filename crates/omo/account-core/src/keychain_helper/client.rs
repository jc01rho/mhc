//! omo `packages/account-core/src/keychain-helper/client.ts`.

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use process_wrap::tokio::{ChildWrapper, CommandWrap};
use serde::{Deserialize, Deserializer, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub type LeaseError = Box<dyn Error + Send + Sync>;
pub type LeaseFuture<'a> = Pin<Box<dyn Future<Output = Result<(), LeaseError>> + Send + 'a>>;

/// `<A>.old` is slot 0; retired copies rotate through `<A>.old.1` ... `<A>.old.7` (upstream RULING-73).
pub const OLD_SLOT_COUNT: u8 = 8;

/// The single message both slot parsers use, so the accepted range and the text that names it cannot drift apart.
const OLD_SLOT_RANGE: &str = "old slot must be an integer from 0 to 7";

pub trait HelperLease: Send + Sync {
    fn hand_over(&self, pid: u32) -> LeaseFuture<'_>;
    fn restore(&self) -> LeaseFuture<'_>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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

impl HelperVerb {
    pub fn mutates(self) -> bool {
        match self {
            Self::Read | Self::Approve => false,
            Self::Write
            | Self::Stage
            | Self::Retire
            | Self::Promote
            | Self::Remove
            | Self::StoreCreate
            | Self::StoreActivate
            | Self::StoreDeactivate
            | Self::StoreErase => true,
        }
    }
}

impl fmt::Display for HelperVerb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Read => "read",
            Self::Approve => "approve",
            Self::Write => "write",
            Self::Stage => "stage",
            Self::Retire => "retire",
            Self::Promote => "promote",
            Self::Remove => "remove",
            Self::StoreCreate => "store-create",
            Self::StoreActivate => "store-activate",
            Self::StoreDeactivate => "store-deactivate",
            Self::StoreErase => "store-erase",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum HelperStore {
    Omo,
    OmoMigrate,
    Login,
}

#[derive(Clone, PartialEq, Eq)]
pub struct HelperCall {
    pub verb: HelperVerb,
    pub account: String,
    pub value: Option<String>,
    pub store: Option<HelperStore>,
}

impl fmt::Debug for HelperCall {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HelperCall")
            .field("verb", &self.verb)
            .field("account", &self.account)
            .field("value", &self.value.as_ref().map(|_| "[REDACTED]"))
            .field("store", &self.store)
            .finish()
    }
}

#[derive(Serialize)]
struct HelperRequest<'a> {
    v: u8,
    verb: HelperVerb,
    account: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    store: Option<HelperStore>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OldSlot(u8);

impl OldSlot {
    pub const ZERO: Self = Self(0);

    pub fn index(self) -> u8 {
        self.0
    }
}

impl TryFrom<u8> for OldSlot {
    type Error = &'static str;

    fn try_from(value: u8) -> Result<Self, Self::Error> {
        if value < OLD_SLOT_COUNT {
            Ok(Self(value))
        } else {
            Err(OLD_SLOT_RANGE)
        }
    }
}

impl<'de> Deserialize<'de> for OldSlot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = f64::deserialize(deserializer)?;
        (0_u8..OLD_SLOT_COUNT)
            .find(|slot| f64::from(*slot) == value)
            .map(Self)
            .ok_or_else(|| serde::de::Error::custom(OLD_SLOT_RANGE))
    }
}

fn optional_field<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct HelperPresent {
    pub staging: bool,
    pub old: bool,
    #[serde(default, deserialize_with = "optional_field")]
    pub old_slots: Option<Vec<OldSlot>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HelperPartition {
    Ours,
    Other,
    None,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HelperRefusal {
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

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HelperReply {
    #[serde(default, deserialize_with = "optional_field")]
    pub owned: Option<bool>,
    #[serde(default, deserialize_with = "optional_field")]
    pub value: Option<String>,
    #[serde(default, deserialize_with = "optional_field")]
    pub marker: Option<bool>,
    #[serde(default, deserialize_with = "optional_field")]
    pub cdat: Option<f64>,
    #[serde(default, deserialize_with = "optional_field")]
    pub mdat: Option<f64>,
    #[serde(default, deserialize_with = "optional_field")]
    pub partition: Option<HelperPartition>,
    #[serde(default, deserialize_with = "optional_field")]
    pub present: Option<HelperPresent>,
    #[serde(default, deserialize_with = "optional_field")]
    pub missing: Option<bool>,
    #[serde(default, deserialize_with = "optional_field")]
    pub recover: Option<bool>,
    #[serde(default, deserialize_with = "optional_field")]
    pub ok: Option<bool>,
    #[serde(default, deserialize_with = "optional_field")]
    pub created: Option<bool>,
    #[serde(default, deserialize_with = "optional_field")]
    pub skipped: Option<bool>,
    #[serde(default, deserialize_with = "optional_field")]
    pub slot: Option<OldSlot>,
    #[serde(default, deserialize_with = "optional_field")]
    pub error: Option<HelperRefusal>,
    #[serde(default, deserialize_with = "optional_field")]
    pub reason: Option<String>,
    #[serde(default, deserialize_with = "optional_field")]
    pub status: Option<f64>,
}

impl fmt::Debug for HelperReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HelperReply")
            .field("owned", &self.owned)
            .field("value", &self.value.as_ref().map(|_| "[REDACTED]"))
            .field("marker", &self.marker)
            .field("cdat", &self.cdat)
            .field("mdat", &self.mdat)
            .field("partition", &self.partition)
            .field("present", &self.present)
            .field("missing", &self.missing)
            .field("recover", &self.recover)
            .field("ok", &self.ok)
            .field("created", &self.created)
            .field("skipped", &self.skipped)
            .field("slot", &self.slot)
            .field("error", &self.error)
            .field("reason", &self.reason.as_ref().map(|_| "[REDACTED]"))
            .field("status", &self.status)
            .finish()
    }
}

#[derive(thiserror::Error)]
pub enum HelperError {
    #[error("the {0} helper call needs the session lock")]
    LeaseRequired(HelperVerb),
    #[error("the keychain helper could not start")]
    Spawn(#[source] std::io::Error),
    #[error("the keychain helper did not provide its {0}")]
    MissingPipe(&'static str),
    #[error("the keychain helper did not provide a process id")]
    MissingPid,
    #[error("the keychain helper request could not be encoded")]
    Encode(#[source] serde_json::Error),
    #[error("the keychain helper communication failed")]
    Io(#[source] std::io::Error),
    #[error("the keychain helper exited without a complete reply")]
    NoReply,
    #[error("the keychain helper sent a reply that is not JSON")]
    InvalidJson,
    #[error("the keychain helper sent an unexpected reply")]
    UnexpectedReply,
    #[error("the session lock could not be handed over")]
    Handover(#[source] LeaseError),
    #[error("the session lock could not be restored")]
    Restore(#[source] LeaseError),
    // `thiserror` carries one source per variant, so the helper's own failure is the chain and the restore failure is
    // named in the message above; both stay readable instead of one silently winning.
    #[error(
        "the helper call failed ({call}) and the session lock could not be restored ({restore})"
    )]
    CallAndRestore {
        #[source]
        call: Box<HelperError>,
        restore: LeaseError,
    },
    #[error("the helper task failed")]
    Task(#[source] tokio::task::JoinError),
}

impl fmt::Debug for HelperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LeaseRequired(verb) => f.debug_tuple("LeaseRequired").field(verb).finish(),
            Self::Spawn(error) => f.debug_tuple("Spawn").field(error).finish(),
            Self::MissingPipe(pipe) => f.debug_tuple("MissingPipe").field(pipe).finish(),
            Self::MissingPid => f.write_str("MissingPid"),
            Self::Encode(error) => f.debug_tuple("Encode").field(error).finish(),
            Self::Io(error) => f.debug_tuple("Io").field(error).finish(),
            Self::NoReply => f.write_str("NoReply"),
            Self::InvalidJson => f.write_str("InvalidJson"),
            Self::UnexpectedReply => f.write_str("UnexpectedReply"),
            Self::Handover(_) => f.write_str("Handover"),
            Self::Restore(_) => f.write_str("Restore"),
            Self::CallAndRestore { .. } => f.write_str("CallAndRestore"),
            Self::Task(_) => f.write_str("Task"),
        }
    }
}

/// The helper keeps its own session and reports on its own; waiting here would let a helper that never exits hold the
/// caller forever, so the child is reaped by its own task instead of being dropped unreaped.
fn reap(mut child: Box<dyn ChildWrapper>) {
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
}

fn spawn_detached(path: &Path) -> Result<Box<dyn ChildWrapper>, HelperError> {
    // The helper is given a clean environment plus `HOME` only, matching the source exactly: a sidecar that carried
    // this process's whole environment could hand the helper credentials it must not see.
    let mut command = CommandWrap::with_new(path, |command| {
        command
            .env_clear()
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        if let Some(home) = std::env::var_os("HOME") {
            command.env("HOME", home);
        }
    });
    #[cfg(unix)]
    command.wrap(process_wrap::tokio::ProcessSession);
    #[cfg(windows)]
    detach_windows(command.command_mut());
    command.spawn().map_err(HelperError::Spawn)
}

#[cfg(windows)]
fn detach_windows(command: &mut tokio::process::Command) {
    use std::os::windows::process::CommandExt;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
}

/// The largest reply this client accepts. A helper reply is a short JSON object, so anything past this bound is not a
/// reply we can use, and reading it would let a misbehaving helper grow this process's memory without limit.
const MAX_REPLY_BYTES: u64 = 64 * 1024;

/// Run a helper from a path already verified by the helper-access layer.
///
/// Once started, the call continues even if its waiting caller is cancelled, so an
/// in-progress mutation retains the lock handover until the helper answers. That holds
/// while this process's runtime lives; a runtime shut down inside a call drops the task
/// between handover and restore, and the session lock stays with the helper.
///
/// The wait for the reply has no wall-clock deadline on purpose. This process hands the session lock to the helper
/// before sending a mutation, so abandoning the wait early would take the lock back while the helper may still be
/// using it; the reply or the helper's exit is what ends the call.
pub async fn call_helper(
    path: PathBuf,
    call: HelperCall,
    lease: Option<Arc<dyn HelperLease>>,
) -> Result<HelperReply, HelperError> {
    let lease = if call.verb.mutates() {
        Some(lease.ok_or(HelperError::LeaseRequired(call.verb))?)
    } else {
        None
    };
    tokio::spawn(run_owned(path, call, lease))
        .await
        .map_err(HelperError::Task)?
}

async fn run_owned(
    path: PathBuf,
    call: HelperCall,
    lease: Option<Arc<dyn HelperLease>>,
) -> Result<HelperReply, HelperError> {
    run_helper(&path, &call, lease.as_deref()).await
}

async fn run_helper(
    path: &Path,
    call: &HelperCall,
    lease: Option<&dyn HelperLease>,
) -> Result<HelperReply, HelperError> {
    let mut child = spawn_detached(path)?;
    // A child that cannot supply its pid or pipes never receives the request, so it is reaped here instead of being
    // dropped unreaped; the same holds when the lock cannot be handed over, which aborts the call before the request.
    let pid = match child.id() {
        Some(pid) => pid,
        None => {
            reap(child);
            return Err(HelperError::MissingPid);
        }
    };
    let (mut stdin, stdout) = {
        let stdin = child.stdin().take();
        let stdout = child.stdout().take();
        match (stdin, stdout) {
            (Some(stdin), Some(stdout)) => (stdin, stdout),
            (stdin, stdout) => {
                drop(stdin);
                drop(stdout);
                reap(child);
                return Err(HelperError::MissingPipe("stdin or stdout"));
            }
        }
    };
    if let Some(lease) = lease {
        if let Err(error) = lease.hand_over(pid).await {
            drop(stdin);
            reap(child);
            return Err(HelperError::Handover(error));
        }
    }

    let request = HelperRequest {
        v: 1,
        verb: call.verb,
        account: &call.account,
        value: call.value.as_deref(),
        store: call.store,
    };
    let result = async {
        let mut payload = serde_json::to_vec(&request).map_err(HelperError::Encode)?;
        payload.push(b'\n');
        stdin.write_all(&payload).await.map_err(HelperError::Io)?;
        stdin.flush().await.map_err(HelperError::Io)?;
        let mut line = Vec::new();
        let mut reader = BufReader::new(stdout.take(MAX_REPLY_BYTES));
        reader
            .read_until(b'\n', &mut line)
            .await
            .map_err(HelperError::Io)?;
        if line.len() as u64 == MAX_REPLY_BYTES && line.last() != Some(&b'\n') {
            return Err(HelperError::UnexpectedReply);
        }
        if line.last() != Some(&b'\n') {
            return Err(HelperError::NoReply);
        }
        line.pop();
        Ok(line)
    }
    .await;
    let restored = match lease {
        Some(lease) => lease.restore().await,
        None => Ok(()),
    };
    // The stdin pipe closes only after the lock is back, so the helper cannot read end-of-input and start its next
    // action while this process still believes the lock is someone else's.
    drop(stdin);
    reap(child);
    let line = match (result, restored) {
        (Ok(line), Ok(())) => line,
        (Err(error), Ok(())) => return Err(error),
        (Ok(_), Err(error)) => return Err(HelperError::Restore(error)),
        (Err(call), Err(restore)) => {
            return Err(HelperError::CallAndRestore {
                call: Box::new(call),
                restore,
            });
        }
    };
    let text = std::str::from_utf8(&line).map_err(|_| HelperError::InvalidJson)?;
    serde_json::from_str::<HelperReply>(text).map_err(|error| match error.classify() {
        serde_json::error::Category::Data => HelperError::UnexpectedReply,
        _ => HelperError::InvalidJson,
    })
}
