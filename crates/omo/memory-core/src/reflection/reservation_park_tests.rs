//! Reservation cases from `reflection/reservation.ts` and `reservation-park.test.ts`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};

use tempfile::TempDir;

use super::{
    CompleteOptions, ReflectionLauncherIdentity, ReflectionOutcome, ReflectionRequest,
    ReflectionReservationStore, ReflectionReservationStoreOptions, ReflectionTrigger,
    ReservationError,
};
use crate::identity::layout::build_identity_paths;
use crate::identity::resolve::MemoryIdentity;
use crate::journal::{TranscriptJournal, TranscriptJournalOptions, TranscriptProjection};
use crate::reflection::machine::{CapturedConversation, DreamOrigin, TriggerConfig};
use crate::reflection::park::{
    ReflectionFailureSignal, ReflectionParkState, apply_reflection_park_failure,
};
use crate::reflection::park_file::ReflectionParkFile;
use crate::support::time::{format_rfc3339_millis, parse_rfc3339};

struct Fixture {
    store: ReflectionReservationStore,
    journal: TranscriptJournal,
    reflection_dir: PathBuf,
    runtime_dir: PathBuf,
    now: Arc<AtomicI64>,
    journal_available: Arc<AtomicBool>,
    next_id: Arc<AtomicUsize>,
}

fn fixture(temp: &TempDir) -> Fixture {
    let paths = build_identity_paths(&temp.path().join("memory"), "agent-test");
    let reflection_dir = paths.reflection.clone();
    let runtime_dir = paths.runtime.clone();
    let journal_dir = paths.transcripts.join("conversation-a");
    std::fs::create_dir_all(&paths.reflection).unwrap();
    std::fs::create_dir_all(&paths.locks).unwrap();
    std::fs::create_dir_all(&journal_dir).unwrap();
    let journal = TranscriptJournal::new(TranscriptJournalOptions::new(&journal_dir));
    journal
        .reconcile(&[TranscriptProjection::Assistant {
            message_id: "assistant-1".into(),
            text_blocks: vec!["one".into()],
            reasoning_blocks: Vec::new(),
            tool_calls: Vec::new(),
        }])
        .unwrap();
    let now = Arc::new(AtomicI64::new(
        parse_rfc3339("2026-09-15T06:00:00.000Z").unwrap(),
    ));
    let journal_available = Arc::new(AtomicBool::new(true));
    let next_id = Arc::new(AtomicUsize::new(0));
    let journal_gate = Arc::clone(&journal_available);
    let clock = Arc::clone(&now);
    let ids = Arc::clone(&next_id);
    let store = ReflectionReservationStore::new(ReflectionReservationStoreOptions {
        identity: MemoryIdentity {
            id: "agent-test".into(),
            safe_slug: "agent-test".into(),
            paths,
        },
        config: TriggerConfig {
            step_count: Some(1),
            on_compaction: Some(true),
            snapshot_max_bytes: None,
        },
        get_journal: Arc::new(move |id| {
            if id != "conversation-a" || !journal_gate.load(Ordering::SeqCst) {
                return Err(ReservationError::Journal("journal unavailable".into()));
            }
            Ok(TranscriptJournal::new(TranscriptJournalOptions::new(
                &journal_dir,
            )))
        }),
        create_run_id: Some(Arc::new(move || {
            format!("run-{}", ids.fetch_add(1, Ordering::SeqCst) + 1)
        })),
        now_iso: Some(Arc::new(move || {
            format_rfc3339_millis(clock.load(Ordering::SeqCst))
        })),
        launcher_identity: Some(Arc::new(|| ReflectionLauncherIdentity {
            pid: 4242,
            hostname: "fixture-host".into(),
            process_start: Some("fixture-start".into()),
        })),
    });
    Fixture {
        store,
        journal,
        reflection_dir,
        runtime_dir,
        now,
        journal_available,
        next_id,
    }
}

fn request(journal: &TranscriptJournal, trigger: ReflectionTrigger) -> ReflectionRequest {
    let snapshot = journal.capture_reflection_snapshot(None).unwrap().unwrap();
    ReflectionRequest {
        trigger,
        origin: None,
        conversation_ids: vec!["conversation-a".into()],
        snapshots: vec![CapturedConversation {
            conversation_id: "conversation-a".into(),
            snapshot,
        }],
        focus: None,
        recent_n: None,
        target_doc: None,
    }
}

fn failure(definitive: bool) -> ReflectionFailureSignal {
    ReflectionFailureSignal {
        fingerprint: "spawn_failed:model".into(),
        retryable: false,
        definitive,
        reason: Some("spawn_failed".into()),
        detail: Some("model".into()),
    }
}

#[test]
fn deferred_success_preserves_journal_pending_and_existing_park() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    item.journal.set_pending_compaction(true).unwrap();
    let active = item
        .store
        .try_reserve(request(&item.journal, ReflectionTrigger::Compaction), None)
        .unwrap();
    let pending = item
        .store
        .try_reserve(request(&item.journal, ReflectionTrigger::Manual), None)
        .unwrap();
    let park = apply_reflection_park_failure(
        &ReflectionParkState::default(),
        "older-run",
        "2026-09-15T06:00:00.000Z",
        &failure(true),
    );
    ReflectionParkFile::new(&item.reflection_dir)
        .write(&park)
        .unwrap();
    let before_journal = item.journal.get_state().unwrap();
    let pending_bytes = std::fs::read(item.reflection_dir.join("pending.json")).unwrap();
    let park_bytes = std::fs::read(item.reflection_dir.join("park.json")).unwrap();
    item.journal_available.store(false, Ordering::SeqCst);

    let result = item
        .store
        .complete_with_park(
            &active.run.run_id,
            ReflectionOutcome::Merged,
            CompleteOptions {
                promote_pending: false,
            },
            None,
        )
        .unwrap();

    assert_eq!(result.outcome, ReflectionOutcome::Merged);
    assert!(result.launch.is_none());
    assert_eq!(result.park.state, park);
    assert!(result.park.parked);
    assert!(!result.park.just_parked);
    assert_eq!(item.journal.get_state().unwrap(), before_journal);
    assert_eq!(
        std::fs::read(item.reflection_dir.join("park.json")).unwrap(),
        park_bytes
    );
    assert_eq!(
        std::fs::read(item.reflection_dir.join("pending.json")).unwrap(),
        pending_bytes
    );
    let state = item.store.read_state().unwrap();
    assert!(state.active.is_none());
    assert_eq!(state.pending.unwrap().run_id, pending.run.run_id);
}

#[test]
fn deferred_completion_rejects_the_wrong_run_without_touching_state() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    item.store
        .try_reserve(request(&item.journal, ReflectionTrigger::Manual), None)
        .unwrap();
    let before = item.store.read_state().unwrap();
    item.journal_available.store(false, Ordering::SeqCst);

    let error = item
        .store
        .complete_with_park(
            "wrong-run",
            ReflectionOutcome::NoChanges,
            CompleteOptions {
                promote_pending: false,
            },
            None,
        )
        .unwrap_err();

    assert!(matches!(error, ReservationError::TransitionFailed(_)));
    assert_eq!(item.store.read_state().unwrap(), before);
}

#[test]
fn deferred_dream_no_changes_does_not_advance_dream_or_journal_state() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let mut dream = request(&item.journal, ReflectionTrigger::Dream);
    dream.origin = Some(DreamOrigin::Idle);
    let active = item.store.try_reserve(dream, None).unwrap();
    let before = item.journal.get_state().unwrap();
    item.journal_available.store(false, Ordering::SeqCst);

    let result = item
        .store
        .complete_with_park(
            &active.run.run_id,
            ReflectionOutcome::NoChanges,
            CompleteOptions {
                promote_pending: false,
            },
            None,
        )
        .unwrap();

    assert_eq!(result.park.state, ReflectionParkState::default());
    assert_eq!(item.journal.get_state().unwrap(), before);
    assert!(!item.runtime_dir.join("dream").join("state.json").exists());
}

#[path = "reservation_park_policy_tests.rs"]
mod policy_tests;
