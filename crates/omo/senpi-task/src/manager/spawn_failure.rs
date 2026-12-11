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

/// The cause recorded when the start→fail pair was refused by the transition table.
pub const SPAWN_TRANSITIONS_NOT_APPLIED: &str =
    "spawn bookkeeping failure transitions were not applied";

/// Logs the persistence failure and commits the terminal sidecar marker at `timestamp`; returns
/// the record every reader now sees, or `None` when the record is gone or the marker failed.
pub fn record_spawn_failure(
    store: &TaskRecordStore,
    record: &TaskRecord,
    error: &StoreError,
    timestamp: &str,
) -> Option<TaskRecord> {
    let message = spawn_failure_message(error);
    utils::logger::log(
        "senpi-task spawn persistence failed",
        Some(&serde_json::json!({ "taskId": record.task_id, "error": message })),
    );
    match store.mark_spawn_failed(record, Some(&message), timestamp) {
        Ok(marked) => marked,
        Err(marker) => {
            utils::logger::log(
                "senpi-task spawn failure marker failed",
                Some(&serde_json::json!({
                    "taskId": record.task_id,
                    "error": describe_store_error(&marker),
                })),
            );
            None
        }
    }
}

/// The start→fail transition pair a refused spawn needs, with the sidecar fallback (upstream
/// `persistSpawnRefusal`): a write error OR a transition the table refused (`applied = false`)
/// commits the terminal marker at the sidecar instead, so a refused spawn never leaves a
/// pending or running record behind. The marker's guards keep an already-terminal record as it
/// is. The preserved cause becomes the returned message.
pub fn persist_spawn_refusal(
    store: &TaskRecordStore,
    record: &TaskRecord,
    timestamp: &str,
    message: &str,
    cause: Option<&StoreError>,
) -> String {
    let refused = || StoreError::TransitionRefused(SPAWN_TRANSITIONS_NOT_APPLIED.to_string());
    let failure = match store.transition(
        &record.task_id,
        &crate::state::TaskTransition::Start {
            timestamp: timestamp.to_string(),
            pid: None,
            child_session_id: None,
        },
    ) {
        Err(error) => Some(error),
        Ok(started) if !started.applied => Some(refused()),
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
            Ok(failed) if !failed.applied => Some(refused()),
            Ok(_) => None,
        },
    };
    if let Some(error) = &failure {
        record_spawn_failure(store, record, error, timestamp);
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

    use crate::state::{TaskRecordInput, TaskStatus, TaskTransition, create_task_record};
    use crate::store::StateDirConfig;
    use std::sync::{Arc, Mutex};

    const AT: &str = "2026-12-12T00:00:00.000Z";

    fn store_in(dir: &std::path::Path) -> TaskRecordStore {
        TaskRecordStore::new(&StateDirConfig {
            project_dir: dir.to_path_buf(),
            task_state_dir: None,
        })
    }

    fn pending(store: &TaskRecordStore) -> TaskRecord {
        let record = create_task_record(
            TaskRecordInput {
                execution_mode: "in-process".into(),
                ..Default::default()
            },
            Some(0),
        )
        .expect("record");
        store.save(&record).expect("save");
        record
    }

    #[test]
    fn a_refused_start_commits_the_terminal_marker_instead_of_leaving_a_running_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_in(dir.path());
        let record = pending(&store);
        // Another writer already started the record: Start is refused (applied = false).
        store
            .transition(
                &record.task_id,
                &TaskTransition::Start {
                    timestamp: AT.into(),
                    pid: None,
                    child_session_id: None,
                },
            )
            .expect("started");
        let message = persist_spawn_refusal(&store, &record, AT, "isolation_unavailable", None);
        assert_eq!(
            message,
            format!("unexpected spawn transition failure: {SPAWN_TRANSITIONS_NOT_APPLIED}")
        );
        let stored = store.load(&record.task_id).expect("load").expect("record");
        assert_eq!(stored.status, TaskStatus::Error);
        assert_eq!(stored.terminal_at.as_deref(), Some(AT));
        assert_eq!(stored.error_message.as_deref(), Some(message.as_str()));
    }

    #[test]
    fn a_refused_fail_keeps_the_terminal_state_a_concurrent_writer_committed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_in(dir.path());
        let record = pending(&store);
        // A cancel lands between the refusal's Start and Fail, so Fail is refused.
        let canceller = store.clone();
        store.set_write_listener(Some(Arc::new(move |written, previous| {
            if previous == Some(TaskStatus::Pending) && written.status == TaskStatus::Running {
                canceller
                    .transition(
                        &written.task_id,
                        &TaskTransition::Cancel {
                            timestamp: AT.into(),
                            error_message: None,
                            run_stats: None,
                        },
                    )
                    .expect("cancel");
            }
        })));
        let message = persist_spawn_refusal(&store, &record, AT, "isolation_unavailable", None);
        store.set_write_listener(None);
        assert_eq!(
            message,
            format!("unexpected spawn transition failure: {SPAWN_TRANSITIONS_NOT_APPLIED}")
        );
        let stored = store.load(&record.task_id).expect("load").expect("record");
        assert_eq!(stored.status, TaskStatus::Cancelled);
    }

    #[test]
    fn an_applied_pair_returns_the_callers_message_and_fails_the_record() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_in(dir.path());
        let record = pending(&store);
        let edges = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&edges);
        store.set_write_listener(Some(Arc::new(move |written, previous| {
            seen.lock().expect("edges").push((previous, written.status));
        })));
        let message = persist_spawn_refusal(&store, &record, AT, "isolation_unavailable", None);
        store.set_write_listener(None);
        assert_eq!(message, "isolation_unavailable");
        assert_eq!(
            *edges.lock().expect("edges"),
            vec![
                (Some(TaskStatus::Pending), TaskStatus::Running),
                (Some(TaskStatus::Running), TaskStatus::Error),
            ]
        );
    }
}
