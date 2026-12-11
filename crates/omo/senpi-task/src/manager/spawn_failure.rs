//! `manager/spawn-failure.ts` (omo#11269, 33d3e94b3d, 844cc01d4c): a spawn whose bookkeeping
//! write fails is still terminated durably, and the failure cause is preserved (sanitized)
//! instead of being relabelled. Only an exhausted Windows rename hold classifies as
//! "spawn bookkeeping failed"; anything else is an unexpected transition failure.

use crate::state::TaskRecord;
use crate::store::{StoreError, TaskRecordStore, describe_store_error};

pub fn spawn_failure_message(error: &StoreError) -> String {
    let kind = if matches!(error, StoreError::RecordWrite(_)) {
        "spawn bookkeeping failed"
    } else {
        "unexpected spawn transition failure"
    };
    format!("{kind}: {}", describe_store_error(error))
}

/// Logs the persistence failure and commits the terminal sidecar marker; returns the record
/// every reader now sees, or `None` when the record is gone.
pub fn record_spawn_failure(
    store: &TaskRecordStore,
    record: &TaskRecord,
    error: &StoreError,
) -> Option<TaskRecord> {
    let message = spawn_failure_message(error);
    utils::logger::log(
        "senpi-task spawn persistence failed",
        Some(&serde_json::json!({ "taskId": record.task_id, "error": message })),
    );
    store
        .mark_spawn_failed(record, Some(&message))
        .ok()
        .flatten()
}

/// The start→fail transition pair a refused spawn needs, with the sidecar fallback: when either
/// transition refuses (a held Windows target), the terminal marker is committed at the sidecar
/// instead and the preserved cause becomes the returned message.
pub fn persist_spawn_refusal(
    store: &TaskRecordStore,
    record: &TaskRecord,
    timestamp: &str,
    message: &str,
    cause: Option<&StoreError>,
) -> String {
    let started = store.transition(
        &record.task_id,
        &crate::state::TaskTransition::Start {
            timestamp: timestamp.to_string(),
            pid: None,
            child_session_id: None,
        },
    );
    let failure = match started {
        Err(error) => Some(error),
        Ok(result) if !result.applied => None,
        Ok(_) => match store.transition(
            &record.task_id,
            &crate::state::TaskTransition::Fail {
                timestamp: timestamp.to_string(),
                error_message: message.to_string(),
                killed: false,
                run_stats: None,
            },
        ) {
            Err(error) => Some(error),
            Ok(result) if !result.applied => None,
            Ok(_) => None,
        },
    };
    if let Some(error) = &failure {
        record_spawn_failure(store, record, error);
        return spawn_failure_message(error);
    }
    if cause.is_some() {
        utils::logger::log(
            "senpi-task spawn persistence failed",
            Some(&serde_json::json!({ "taskId": record.task_id, "error": message })),
        );
    }
    message.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_exhausted_windows_hold_is_bookkeeping_classified() {
        let held = StoreError::RecordWrite("EPERM file=x.json: denied".into());
        assert_eq!(
            spawn_failure_message(&held),
            "spawn bookkeeping failed: EPERM file=x.json: denied"
        );
        let other = StoreError::Io(std::io::Error::from_raw_os_error(28));
        assert!(spawn_failure_message(&other).starts_with("unexpected spawn transition failure:"));
    }
}
