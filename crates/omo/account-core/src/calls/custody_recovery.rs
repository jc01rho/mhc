//! omo `packages/account-core/src/calls/custody-recovery.ts`: closing operations whose starter is
//! provably gone, and dropping only records whose operation is closed and past retention.

use std::collections::HashSet;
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
    Some(now - at.timestamp_millis())
}

/// Whether a started record's starter is provably gone, and under which code.
pub fn interruption(record: &CustodyRecord, now: i64, own: Option<&str>) -> Option<Interruption> {
    let age = age(record, now)?;
    let Some(pid) = record.pid else {
        return (age >= OPERATION_DEADLINE_MS).then_some(Interruption::DeadlinePassed);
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
    if age < RETENTION_MS {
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

/// Closes provably interrupted operations and prunes closed records past retention. Every other
/// line, including one that does not parse, is kept byte for byte.
pub fn recover_custody_log(path: &Path, now: i64) -> std::io::Result<Vec<CustodyRecord>> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let lines: Vec<&str> = text.split('\n').filter(|line| !line.is_empty()).collect();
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
    let ended: HashSet<String> = records
        .iter()
        .filter(|record| record.is_terminal())
        .map(|record| record.operation_id.clone())
        .collect();
    let own = process_scope();
    let mut closings = Vec::new();
    for record in records
        .iter()
        .filter(|record| record.is_started() && !ended.contains(&record.operation_id))
    {
        if let Some(cause) = interruption(record, now, own.as_deref()) {
            closings.push(record.closing(random_id()?, now, cause));
        }
    }
    if !closings.is_empty() {
        append_records(path, &closings)?;
    }
    Ok(closings)
}

fn write_records<'a>(path: &Path, lines: impl Iterator<Item = &'a str>) -> std::io::Result<()> {
    let body: String = lines.map(|line| format!("{line}\n")).collect();
    let staging = super::custody_log::staged_path(path, &random_id()?)?;
    super::custody_log::write_private(&staging, body.as_bytes())?;
    match std::fs::rename(&staging, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&staging);
            Err(error)
        }
    }
}

fn append_records(path: &Path, records: &[CustodyRecord]) -> std::io::Result<()> {
    let body: String = records
        .iter()
        .map(|record| format!("{}\n", record.to_line()))
        .collect();
    super::custody_log::append_private(path, body.as_bytes())
}

/// The outcome a closed operation carries.
pub fn interrupted() -> CustodyOutcome {
    CustodyOutcome::Interrupted
}
