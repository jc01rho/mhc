//! omo `packages/account-core/src/calls/custody-log.ts`: the append-only, owner-only record of
//! custody-bearing calls, two records per call joined by an operation id.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use super::custody_lock::{DEFAULT_WAIT, LockWait, SystemClock, random_id, with_custody_lock_at};
use super::custody_owner_only::{
    CustodyOwnerOnly, OwnerOnlyPass, UnprotectedWarning, warn_unprotected,
};
use super::custody_recovery::{Interruption, recover_custody_log};
use super::outcome::{CallOutcome, Refusal};
use super::process_scope::{NamedScope, process_scope, process_start};

pub const AUDIT_UNAVAILABLE_NOTE: &str =
    "omo: the custody log could not be written, so this change is not recorded in it.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrincipalKind {
    Person,
    Script,
    Session,
    Connector,
    Service,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustodyPrincipal {
    pub kind: PrincipalKind,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CustodyCapability {
    #[serde(rename = "account.signIn")]
    SignIn,
    #[serde(rename = "account.signOut")]
    SignOut,
    #[serde(rename = "account.forget")]
    Forget,
    #[serde(rename = "account.store.enable")]
    StoreEnable,
    #[serde(rename = "account.store.disable")]
    StoreDisable,
    #[serde(rename = "account.adopt")]
    Adopt,
    #[serde(rename = "account.credentials.handOver")]
    CredentialsHandOver,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustodyOutcome {
    Ok,
    Refused,
    Cancelled,
    Partial,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustodyPhase {
    Started,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CustodyDestination {
    Store,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustodyRecord {
    pub id: String,
    pub at: String,
    pub operation_id: String,
    pub principal: CustodyPrincipal,
    pub capability: CustodyCapability,
    pub destination: CustodyDestination,
    pub phase: CustodyPhase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(default, skip_serializing_if = "NamedScope::is_absent")]
    pub starter_start: NamedScope,
    #[serde(default, skip_serializing_if = "NamedScope::is_absent")]
    pub starter_scope: NamedScope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<CustodyOutcome>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl CustodyRecord {
    pub fn is_started(&self) -> bool {
        self.phase == CustodyPhase::Started
    }

    pub fn is_terminal(&self) -> bool {
        self.phase == CustodyPhase::Terminal
    }

    pub fn to_line(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    /// The terminal record recovery writes for this operation, under its own principal and code.
    pub fn closing(&self, id: String, now: i64, cause: Interruption) -> Self {
        Self {
            id,
            at: timestamp(now),
            operation_id: self.operation_id.clone(),
            principal: self.principal.clone(),
            capability: self.capability,
            destination: CustodyDestination::Store,
            phase: CustodyPhase::Terminal,
            pid: None,
            starter_start: NamedScope::Absent,
            starter_scope: NamedScope::Absent,
            outcome: Some(CustodyOutcome::Interrupted),
            code: Some(cause.code().to_owned()),
        }
    }

    fn terminal(
        operation_id: String,
        principal: &CustodyPrincipal,
        capability: CustodyCapability,
        now: i64,
        outcome: CustodyOutcome,
        code: Option<String>,
    ) -> std::io::Result<Self> {
        Ok(Self {
            id: random_id()?,
            at: timestamp(now),
            operation_id,
            principal: principal.clone(),
            capability,
            destination: CustodyDestination::Store,
            phase: CustodyPhase::Terminal,
            pid: None,
            starter_start: NamedScope::Absent,
            starter_scope: NamedScope::Absent,
            outcome: Some(outcome),
            code,
        })
    }
}

/// The ISO-8601 millisecond timestamp every record carries.
pub fn timestamp(now: i64) -> String {
    chrono::DateTime::from_timestamp_millis(now)
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

pub fn custody_log_path(home: &str) -> PathBuf {
    Path::new(home)
        .join(".omo")
        .join("account-state")
        .join("custody.jsonl")
}

fn writable() -> std::fs::OpenOptions {
    let mut options = std::fs::OpenOptions::new();
    options.write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = writable().create(true).truncate(true).open(path)?;
    file.write_all(bytes)?;
    restrict(path);
    Ok(())
}

pub(crate) fn append_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = writable().create(true).append(true).open(path)?;
    file.write_all(bytes)?;
    restrict(path);
    Ok(())
}

fn restrict(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

/// `<path>.<suffix>.tmp`, the staging file a rewrite or an append goes through.
pub(crate) fn staged_path(path: &Path, suffix: &str) -> std::io::Result<PathBuf> {
    let mut text = path.as_os_str().to_owned();
    text.push(format!(".{suffix}.tmp"));
    Ok(PathBuf::from(text))
}

fn create_directory(directory: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)
}

/// A failure a custody-bearing call can raise; its code is what the terminal record stores.
pub trait AuditFailure {
    fn code(&self) -> &'static str;
}

pub struct CustodyOperation {
    recorded: bool,
    end: Box<dyn FnOnce(CustodyOutcome, Option<String>) -> std::io::Result<bool>>,
}

impl CustodyOperation {
    pub fn recorded(&self) -> bool {
        self.recorded
    }

    pub fn end(self, outcome: CustodyOutcome, code: Option<String>) -> std::io::Result<bool> {
        (self.end)(outcome, code)
    }
}

pub struct CustodyLogBuilder {
    home: String,
    principal: CustodyPrincipal,
    now: Option<Arc<dyn Fn() -> i64 + Send + Sync>>,
    wait: LockWait,
    owner_only: Option<OwnerOnlyPass>,
    verified_pass_required: bool,
    unprotected: UnprotectedWarning,
}

impl CustodyLogBuilder {
    pub fn new(home: impl Into<String>, principal: CustodyPrincipal) -> Self {
        Self {
            home: home.into(),
            principal,
            now: None,
            wait: DEFAULT_WAIT,
            owner_only: None,
            verified_pass_required: cfg!(windows),
            unprotected: Arc::new(warn_unprotected),
        }
    }

    /// Declares whether this platform needs a verified protection pass, and how its absence is
    /// reported. Without a pass the record is still written, as upstream always writes it.
    pub fn verified_pass_required(
        mut self,
        required: bool,
        unprotected: UnprotectedWarning,
    ) -> Self {
        self.verified_pass_required = required;
        self.unprotected = unprotected;
        self
    }

    pub fn now(mut self, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        self.now = Some(now);
        self
    }

    pub fn wait(mut self, wait: LockWait) -> Self {
        self.wait = wait;
        self
    }

    pub fn owner_only(mut self, pass: OwnerOnlyPass) -> Self {
        self.owner_only = Some(pass);
        self
    }

    pub fn build(self) -> CustodyLog {
        let path = custody_log_path(&self.home);
        let directory = path.parent().map(Path::to_path_buf).unwrap_or_default();
        let now = self
            .now
            .unwrap_or_else(|| Arc::new(|| chrono::Utc::now().timestamp_millis()));
        let guard = self
            .owner_only
            .map(|pass| Arc::new(CustodyOwnerOnly::new(pass, Arc::clone(&now))));
        CustodyLog {
            path: Arc::new(path),
            directory: Arc::new(directory),
            principal: Arc::new(self.principal),
            now,
            wait: self.wait,
            guard,
            verified_pass_required: self.verified_pass_required,
            unprotected: self.unprotected,
        }
    }
}

#[derive(Clone)]
pub struct CustodyLog {
    path: Arc<PathBuf>,
    directory: Arc<PathBuf>,
    principal: Arc<CustodyPrincipal>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    wait: LockWait,
    guard: Option<Arc<CustodyOwnerOnly>>,
    verified_pass_required: bool,
    unprotected: UnprotectedWarning,
}

impl CustodyLog {
    pub fn path(&self) -> &Path {
        &self.path
    }

    fn protect(&self) {
        if let Some(guard) = &self.guard {
            let _ = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(self.path.as_path());
            guard.ensure(&self.directory, Some(self.path.as_path()));
            return;
        }
        if self.verified_pass_required {
            (self.unprotected)(&self.directory);
        }
    }

    fn append_line(&self, line: &str) -> bool {
        if create_directory(&self.directory).is_err() {
            return false;
        }
        match self.try_append(line) {
            Ok(written) => written,
            Err(_) if self.guard.is_none() => false,
            Err(_) => {
                if let Some(guard) = &self.guard {
                    guard.forget(&self.directory);
                }
                self.try_append(line).unwrap_or(false)
            }
        }
    }

    fn try_append(&self, line: &str) -> std::io::Result<bool> {
        self.protect();
        let clock = SystemClock;
        let written = with_custody_lock_at(
            &self.path,
            || append_private(&self.path, line.as_bytes()),
            self.wait,
            &clock,
        )?;
        Ok(written.is_some_and(|inner| inner.is_ok()))
    }

    fn recover(&self) {
        let clock = SystemClock;
        let now = (self.now)();
        let _ = with_custody_lock_at(
            &self.path,
            || recover_custody_log(&self.path, now),
            super::custody_lock::NO_WAIT,
            &clock,
        );
    }

    pub fn begin(&self, capability: CustodyCapability) -> CustodyOperation {
        self.recover();
        let (Ok(operation_id), Ok(record_id)) = (random_id(), random_id()) else {
            return CustodyOperation {
                recorded: false,
                end: Box::new(|_, _| Ok(false)),
            };
        };
        let record = CustodyRecord {
            id: record_id,
            at: timestamp((self.now)()),
            operation_id: operation_id.clone(),
            principal: self.principal.as_ref().clone(),
            capability,
            destination: CustodyDestination::Store,
            phase: CustodyPhase::Started,
            pid: Some(std::process::id()),
            starter_start: process_start(std::process::id())
                .map_or(NamedScope::Unknown, NamedScope::Known),
            starter_scope: process_scope().map_or(NamedScope::Unknown, NamedScope::Known),
            outcome: None,
            code: None,
        };
        let recorded = self.append_line(&format!("{}\n", record.to_line()));
        let log = self.clone();
        CustodyOperation {
            recorded,
            end: Box::new(move |outcome, code| {
                let record = CustodyRecord::terminal(
                    operation_id.clone(),
                    log.principal.as_ref(),
                    capability,
                    (log.now)(),
                    outcome,
                    code,
                )?;
                Ok(log.append_line(&format!("{}\n", record.to_line())))
            }),
        }
    }

    /// A call refused before it ran: one terminal `refused` record carrying the refusal's code.
    pub fn refused(&self, capability: CustodyCapability, code: &str) -> bool {
        self.recover();
        let Ok(operation_id) = random_id() else {
            return false;
        };
        let Ok(record) = CustodyRecord::terminal(
            operation_id,
            &self.principal,
            capability,
            (self.now)(),
            CustodyOutcome::Refused,
            Some(code.to_owned()),
        ) else {
            return false;
        };
        self.append_line(&format!("{}\n", record.to_line()))
    }
}

/// This process's own custody log, its principal the OS user running the command.
pub fn process_custody_log(home: &str) -> CustodyLog {
    use std::io::IsTerminal;
    let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();
    CustodyLogBuilder::new(
        home,
        CustodyPrincipal {
            kind: if interactive {
                PrincipalKind::Person
            } else {
                PrincipalKind::Script
            },
            id: os_user_id(),
        },
    )
    .build()
}

#[cfg(unix)]
fn os_user_id() -> String {
    nix::unistd::getuid().as_raw().to_string()
}

#[cfg(not(unix))]
fn os_user_id() -> String {
    std::process::id().to_string()
}

/// A custody-bearing call's value, marked when its record could not be written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audited<Value> {
    pub value: Value,
    pub audit_unavailable: bool,
}

impl<Value> Audited<Value> {
    pub fn plain(value: Value) -> Self {
        Self {
            value,
            audit_unavailable: false,
        }
    }
}

/// How a call's value reads in its terminal record when `ok` alone does not say it.
pub type ValueOutcome<Value> = dyn Fn(&Value) -> (CustodyOutcome, Option<String>);

/// Runs a custody-bearing call between its started and terminal records; a failure is recorded,
/// then returned to the caller unchanged.
pub fn audited<Value, Refusal_, Failure>(
    log: Option<&CustodyLog>,
    capability: CustodyCapability,
    run: impl FnOnce() -> Result<CallOutcome<Value, Refusal_>, Failure>,
    value_outcome: Option<&ValueOutcome<Value>>,
) -> Result<CallOutcome<Audited<Value>, Refusal_>, Failure>
where
    Refusal_: Refusal,
    Failure: AuditFailure,
{
    let Some(log) = log else {
        return run().map(|outcome| match outcome {
            CallOutcome::Ok(value) => CallOutcome::Ok(Audited::plain(value)),
            CallOutcome::Refused(refusal) => CallOutcome::Refused(refusal),
        });
    };
    let operation = log.begin(capability);
    let outcome = match run() {
        Ok(outcome) => outcome,
        Err(error) => {
            let _ = operation.end(CustodyOutcome::Failed, Some(error.code().to_owned()));
            return Err(error);
        }
    };
    let recorded = operation.recorded();
    let (read, code) = match &outcome {
        CallOutcome::Ok(value) => match value_outcome {
            Some(read) => read(value),
            None => (CustodyOutcome::Ok, None),
        },
        CallOutcome::Refused(refusal) if refusal.code() == "cancelled" => {
            (CustodyOutcome::Cancelled, Some(refusal.code().to_owned()))
        }
        CallOutcome::Refused(refusal) => (CustodyOutcome::Refused, Some(refusal.code().to_owned())),
    };
    let ended = operation.end(read, code).unwrap_or(false);
    let unavailable = !recorded || !ended;
    Ok(match outcome {
        CallOutcome::Ok(value) => CallOutcome::Ok(Audited {
            value,
            audit_unavailable: unavailable,
        }),
        CallOutcome::Refused(refusal) => CallOutcome::Refused(refusal),
    })
}
