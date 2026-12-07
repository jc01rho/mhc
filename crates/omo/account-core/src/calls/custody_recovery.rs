//! omo `packages/account-core/src/calls/custody-recovery.ts`: closing operations whose starter is
//! provably gone, and dropping only records whose operation is closed and past retention.

use std::collections::HashSet;
use std::io::Write;
use std::path::Path;

use super::custody_lock::random_id;
use super::custody_log::{CustodyOutcome, CustodyRecord};
use super::process_scope::{NamedProcess, NamedScope, ProcessState, process_scope, process_state};

pub const RETENTION_MS: i64 = 90 * 24 * 60 * 60 * 1000;
/// For a `started` record that names no process: past this, nothing is waiting on it.
pub const OPERATION_DEADLINE_MS: i64 = 60 * 60 * 1000;

/// Why a started operation was closed by recovery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interruption {
    StarterEnded,
    StarterScopeUnreachable,
    StarterIdentityUnknown,
    StarterLegacyUnverified,
    DeadlinePassed,
}

impl Interruption {
    pub fn code(self) -> &'static str {
        match self {
            Self::StarterEnded => "starter_ended",
            Self::StarterScopeUnreachable => "starter_scope_unreachable",
            Self::StarterIdentityUnknown => "starter_identity_unknown",
            Self::StarterLegacyUnverified => "starter_legacy_unverified",
            Self::DeadlinePassed => "deadline_passed",
        }
    }
}

fn parse(line: &str) -> Option<CustodyRecord> {
    serde_json::from_str(line).ok()
}

fn age(record: &CustodyRecord, now: i64) -> Option<i64> {
    let at = chrono::DateTime::parse_from_rfc3339(&record.at).ok()?;
    Some(now.saturating_sub(at.timestamp_millis()))
}

/// Whether a started record's starter is provably gone, and under which code.
pub fn interruption(record: &CustodyRecord, now: i64, own: Option<&str>) -> Option<Interruption> {
    let age = age(record, now);
    let Some(pid) = record.pid else {
        return age
            .is_some_and(|age| age >= OPERATION_DEADLINE_MS)
            .then_some(Interruption::DeadlinePassed);
    };
    let start = match &record.starter_start {
        NamedScope::Known(value) => Some(value.clone()),
        NamedScope::Absent | NamedScope::Unknown => None,
    };
    let named = NamedProcess {
        pid,
        start,
        scope: record.starter_scope.clone(),
    };
    let state = process_state(&named, own);
    match state {
        ProcessState::Gone => return Some(Interruption::StarterEnded),
        ProcessState::Alive => {}
        ProcessState::Elsewhere | ProcessState::Unknown => {}
    }
    if !age.is_some_and(|age| age >= RETENTION_MS) {
        return None;
    }
    match state {
        ProcessState::Elsewhere => Some(Interruption::StarterScopeUnreachable),
        ProcessState::Unknown => Some(Interruption::StarterIdentityUnknown),
        ProcessState::Gone | ProcessState::Alive => record
            .starter_scope
            .is_absent()
            .then_some(Interruption::StarterLegacyUnverified),
    }
}

/// A record past retention whose operation has closed: the prune may drop it.
fn expired(record: &CustodyRecord, now: i64, closed: &HashSet<String>) -> bool {
    closed.contains(&record.operation_id) && age(record, now).is_some_and(|age| age >= RETENTION_MS)
}

/// Closes provably interrupted operations and prunes closed records past retention.
///
/// The caller must hold the custody lock and have verified owner-only access to the log.
/// Every other line, including one that does not parse, is kept byte for byte.
pub fn recover_custody_log(path: &Path, now: i64) -> std::io::Result<Vec<CustodyRecord>> {
    if chrono::DateTime::from_timestamp_millis(now).is_none() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid recovery time",
        ));
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let closed: HashSet<String> = lines
        .iter()
        .filter_map(|line| parse(line))
        .filter(|record| record.is_terminal())
        .map(|record| record.operation_id.clone())
        .collect();
    let kept: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| {
            parse(line).is_some_and(|record| !expired(&record, now, &closed))
                || parse(line).is_none()
        })
        .collect();
    if kept.len() != lines.len() {
        write_records(path, kept.iter().copied())?;
    }
    let records: Vec<CustodyRecord> = kept.iter().filter_map(|line| parse(line)).collect();
    let mut ended: HashSet<String> = records
        .iter()
        .filter(|record| record.is_terminal())
        .map(|record| record.operation_id.clone())
        .collect();
    let own = process_scope();
    let mut closings = Vec::new();
    for record in records.iter().filter(|record| record.is_started()) {
        if ended.contains(&record.operation_id) {
            continue;
        }
        if let Some(cause) = interruption(record, now, own.as_deref()) {
            closings.push(record.closing(random_id()?, now, cause));
            ended.insert(record.operation_id.clone());
        }
    }
    if !closings.is_empty() {
        let needs_newline = kept.last().is_some_and(|line| !line.ends_with('\n'));
        append_records(path, &closings, needs_newline)?;
    }
    Ok(closings)
}

fn write_records<'a>(path: &Path, lines: impl Iterator<Item = &'a str>) -> std::io::Result<()> {
    let body: String = lines.collect();
    let staging = super::custody_log::staged_path(path, &random_id()?)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&staging)?;
    if let Err(error) = file.write_all(body.as_bytes()) {
        drop(file);
        return Err(cleanup_staging(&staging, error));
    }
    drop(file);
    match std::fs::rename(&staging, path) {
        Ok(()) => Ok(()),
        Err(error) => Err(cleanup_staging(&staging, error)),
    }
}

fn cleanup_staging(path: &Path, error: std::io::Error) -> std::io::Error {
    match std::fs::remove_file(path) {
        Ok(()) => error,
        Err(cleanup) if cleanup.kind() == std::io::ErrorKind::NotFound => error,
        Err(cleanup) => {
            std::io::Error::other(format!("{error}; staging cleanup failed: {cleanup}"))
        }
    }
}

fn append_records(
    path: &Path,
    records: &[CustodyRecord],
    needs_newline: bool,
) -> std::io::Result<()> {
    let mut body = String::new();
    if needs_newline {
        body.push('\n');
    }
    for record in records {
        body.push_str(&serde_json::to_string(record).map_err(std::io::Error::other)?);
        body.push('\n');
    }
    super::custody_log::append_private(path, body.as_bytes())
}

/// The outcome a closed operation carries.
pub fn interrupted() -> CustodyOutcome {
    CustodyOutcome::Interrupted
}
