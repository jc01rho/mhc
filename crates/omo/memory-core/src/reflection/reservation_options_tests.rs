//! Completion cases from `reflection/reservation.ts` and the existing promotion contract.

use super::*;
use crate::reflection::CompleteOptions;

#[test]
fn successful_completion_without_promotion_finalizes_and_retains_pending() {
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
        "older",
        "2026-09-15T06:00:00.000Z",
        &failure(true),
    );
    ReflectionParkFile::new(&item.reflection_dir)
        .write(&park)
        .unwrap();

    let result = item
        .store
        .complete_with_options(
            &active.run.run_id,
            ReflectionOutcome::Merged,
            CompleteOptions {
                promote_pending: false,
            },
        )
        .unwrap();

    assert!(result.launch.is_none());
    let journal = item.journal.get_state().unwrap();
    assert_eq!(journal.reflected_completed_steps, 1);
    assert_eq!(journal.pending_compaction, Some(false));
    let state = item.store.read_state().unwrap();
    assert!(state.active.is_none());
    assert_eq!(state.pending.unwrap().run_id, pending.run.run_id);
    assert_eq!(
        item.store.read_park(None).unwrap(),
        ReflectionParkState::default()
    );
}

#[test]
fn failed_completion_without_promotion_records_failure_and_retains_pending() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let active = item
        .store
        .try_reserve(request(&item.journal, ReflectionTrigger::StepCount), None)
        .unwrap();
    let pending = item
        .store
        .try_reserve(request(&item.journal, ReflectionTrigger::Manual), None)
        .unwrap();

    let result = item
        .store
        .complete_with_park(
            &active.run.run_id,
            ReflectionOutcome::Failed,
            CompleteOptions {
                promote_pending: false,
            },
            Some(&failure(true)),
        )
        .unwrap();

    assert!(result.launch.is_none());
    assert!(result.park.parked);
    assert_eq!(
        item.journal.get_state().unwrap().consecutive_failures,
        Some(1)
    );
    let state = item.store.read_state().unwrap();
    assert!(state.active.is_none());
    assert_eq!(state.pending.unwrap().run_id, pending.run.run_id);
}

#[test]
fn deferred_failure_does_not_touch_journal_pending_or_park() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let active = item
        .store
        .try_reserve(request(&item.journal, ReflectionTrigger::StepCount), None)
        .unwrap();
    let pending = item
        .store
        .try_reserve(request(&item.journal, ReflectionTrigger::Manual), None)
        .unwrap();
    let park = apply_reflection_park_failure(
        &ReflectionParkState::default(),
        "older",
        "2026-09-15T06:00:00.000Z",
        &failure(true),
    );
    ReflectionParkFile::new(&item.reflection_dir)
        .write(&park)
        .unwrap();
    let before = item.journal.get_state().unwrap();
    item.journal_available.store(false, Ordering::SeqCst);

    let result = item
        .store
        .defer_completion(&active.run.run_id, ReflectionOutcome::Failed)
        .unwrap();

    assert_eq!(result.park.state, park);
    assert_eq!(item.journal.get_state().unwrap(), before);
    let state = item.store.read_state().unwrap();
    assert!(state.active.is_none());
    assert_eq!(state.pending.unwrap().run_id, pending.run.run_id);
}

#[test]
fn journal_failure_filter_matches_upstream_even_when_park_policy_differs() {
    for (trigger, origin, outcome, expected_failures, expected_parked) in [
        (
            ReflectionTrigger::StepCount,
            None,
            ReflectionOutcome::ParentDirty,
            1,
            false,
        ),
        (
            ReflectionTrigger::StepCount,
            None,
            ReflectionOutcome::Failed,
            1,
            true,
        ),
        (
            ReflectionTrigger::Manual,
            None,
            ReflectionOutcome::Failed,
            0,
            false,
        ),
        (
            ReflectionTrigger::Dream,
            Some(DreamOrigin::Idle),
            ReflectionOutcome::Failed,
            0,
            true,
        ),
    ] {
        let temp = TempDir::new().unwrap();
        let item = fixture(&temp);
        let mut request = request(&item.journal, trigger);
        request.origin = origin;
        let active = item.store.try_reserve(request, None).unwrap();
        let result = item
            .store
            .complete_with_park(
                &active.run.run_id,
                outcome,
                CompleteOptions::default(),
                Some(&failure(true)),
            )
            .unwrap();
        let journal = item.journal.get_state().unwrap();
        assert_eq!(journal.consecutive_failures.unwrap_or(0), expected_failures);
        assert_eq!(journal.next_eligible_at.is_some(), expected_failures > 0);
        assert_eq!(result.park.parked, expected_parked);
    }
}
