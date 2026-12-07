//! Storage scenarios from `reflection/reservation-park.test.ts`.

use std::sync::Barrier;

use super::*;
use crate::reflection::{CompleteOptions, ReflectionEvent, ReservationDecision};

#[test]
fn parking_drops_automatic_pending_and_manual_success_clears_it() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let automatic = request(&item.journal, ReflectionTrigger::StepCount);
    let active = item.store.try_reserve(automatic.clone(), None).unwrap();
    item.store.try_reserve(automatic.clone(), None).unwrap();
    let parked = item
        .store
        .complete_with_park(
            &active.run.run_id,
            ReflectionOutcome::Failed,
            CompleteOptions::default(),
            Some(&failure(true)),
        )
        .unwrap();
    assert!(parked.park.parked);
    assert!(parked.park.just_parked);
    assert!(parked.launch.is_none());
    assert!(item.store.read_state().unwrap().active.is_none());
    assert!(item.store.read_state().unwrap().pending.is_none());
    assert_eq!(
        item.journal.get_state().unwrap().consecutive_failures,
        Some(1)
    );

    let next_id = item.next_id.load(Ordering::SeqCst);
    assert!(matches!(
        item.store.try_reserve_with_park(automatic, None).unwrap(),
        ReservationDecision::Parked { .. }
    ));
    assert_eq!(item.next_id.load(Ordering::SeqCst), next_id);
    assert!(matches!(
        item.store
            .evaluate_with_park("conversation-a", ReflectionEvent::Settled { success: true })
            .unwrap(),
        Some(ReservationDecision::Parked { .. })
    ));
    let manual = item
        .store
        .try_reserve(request(&item.journal, ReflectionTrigger::Manual), None)
        .unwrap();
    let cleared = item
        .store
        .complete_with_park(
            &manual.run.run_id,
            ReflectionOutcome::NoChanges,
            CompleteOptions::default(),
            None,
        )
        .unwrap();
    assert!(!cleared.park.parked);
    assert_eq!(
        item.store.read_park(None).unwrap(),
        ReflectionParkState::default()
    );
    assert!(!item.reflection_dir.join("park.json").exists());
}

#[test]
fn repeated_automatic_failures_park_at_the_retryability_threshold() {
    for (retryable, threshold) in [(false, 3), (true, 6)] {
        let temp = TempDir::new().unwrap();
        let item = fixture(&temp);
        let automatic = request(&item.journal, ReflectionTrigger::StepCount);
        let mut signal = failure(false);
        signal.retryable = retryable;
        for index in 1..=threshold {
            let active = item.store.try_reserve(automatic.clone(), None).unwrap();
            let result = item
                .store
                .complete_with_park(
                    &active.run.run_id,
                    ReflectionOutcome::Failed,
                    CompleteOptions::default(),
                    Some(&signal),
                )
                .unwrap();
            assert_eq!(result.park.parked, index == threshold);
            assert_eq!(result.park.just_parked, index == threshold);
        }
        assert_eq!(
            item.journal.get_state().unwrap().consecutive_failures,
            Some(threshold)
        );
        assert!(item.journal.get_state().unwrap().next_eligible_at.is_some());
    }
}

#[test]
fn one_due_probe_is_admitted_and_another_automatic_request_waits() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let automatic = request(&item.journal, ReflectionTrigger::StepCount);
    let active = item.store.try_reserve(automatic.clone(), None).unwrap();
    item.store
        .complete_with_park(
            &active.run.run_id,
            ReflectionOutcome::Failed,
            CompleteOptions::default(),
            Some(&failure(true)),
        )
        .unwrap();
    item.now.fetch_add(6 * 60 * 60_000, Ordering::SeqCst);

    let ReservationDecision::Reserved(probe) = item
        .store
        .try_reserve_with_park(automatic.clone(), None)
        .unwrap()
    else {
        panic!("expected an admitted probe");
    };
    assert_eq!(probe.status, "active");
    let failed_probe = item
        .store
        .complete_with_park(
            &probe.run.run_id,
            ReflectionOutcome::Failed,
            CompleteOptions::default(),
            Some(&failure(true)),
        )
        .unwrap();
    assert!(!failed_probe.park.just_parked);
    assert_eq!(failed_probe.park.state.streak, 2.0);
    assert!(matches!(
        item.store.try_reserve_with_park(automatic, None).unwrap(),
        ReservationDecision::Parked { .. }
    ));
    let state = item.store.read_park(None).unwrap();
    assert_eq!(
        state.last_probe_at.as_deref(),
        Some("2026-09-15T12:00:00.000Z")
    );
}

#[test]
fn repeated_dirty_parent_outcomes_do_not_park_automatic_reflection() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let automatic = request(&item.journal, ReflectionTrigger::StepCount);
    for _ in 0..9 {
        let active = item.store.try_reserve(automatic.clone(), None).unwrap();
        let completed = item
            .store
            .complete_with_park(
                &active.run.run_id,
                ReflectionOutcome::ParentDirty,
                CompleteOptions::default(),
                Some(&failure(false)),
            )
            .unwrap();
        assert!(!completed.park.parked);
    }
    assert_eq!(
        item.store.read_park(None).unwrap(),
        ReflectionParkState::default()
    );
    assert_eq!(
        item.store.try_reserve(automatic, None).unwrap().status,
        "active"
    );
}

#[test]
fn simultaneous_due_probes_admit_only_one_run() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let automatic = request(&item.journal, ReflectionTrigger::StepCount);
    let parked = apply_reflection_park_failure(
        &ReflectionParkState::default(),
        "older",
        "2026-09-15T06:00:00.000Z",
        &failure(true),
    );
    ReflectionParkFile::new(&item.reflection_dir)
        .write(&parked)
        .unwrap();
    item.now.fetch_add(6 * 60 * 60_000, Ordering::SeqCst);
    let barrier = Barrier::new(3);
    let decisions = std::thread::scope(|scope| {
        let first_request = automatic.clone();
        let second_request = automatic;
        let store = &item.store;
        let first_barrier = &barrier;
        let first = scope.spawn(move || {
            first_barrier.wait();
            store.try_reserve_with_park(first_request, None)
        });
        let second_barrier = &barrier;
        let second = scope.spawn(move || {
            second_barrier.wait();
            store.try_reserve_with_park(second_request, None)
        });
        barrier.wait();
        [
            first.join().unwrap().unwrap(),
            second.join().unwrap().unwrap(),
        ]
    });
    assert_eq!(
        decisions
            .iter()
            .filter(|decision| matches!(decision, ReservationDecision::Reserved(_)))
            .count(),
        1
    );
    assert_eq!(
        decisions
            .iter()
            .filter(|decision| matches!(decision, ReservationDecision::Parked { .. }))
            .count(),
        1
    );
    assert_eq!(item.next_id.load(Ordering::SeqCst), 1);
}

#[test]
fn promoting_deferred_automatic_work_obeys_the_park_gate() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let automatic = request(&item.journal, ReflectionTrigger::StepCount);
    let active = item.store.try_reserve(automatic.clone(), None).unwrap();
    item.store.try_reserve(automatic, None).unwrap();
    item.store
        .defer_completion(&active.run.run_id, ReflectionOutcome::Failed)
        .unwrap();
    let parked = apply_reflection_park_failure(
        &ReflectionParkState::default(),
        "older",
        "2026-09-15T06:00:00.000Z",
        &failure(true),
    );
    ReflectionParkFile::new(&item.reflection_dir)
        .write(&parked)
        .unwrap();

    assert!(item.store.promote_pending(None).unwrap().is_none());
    let state = item.store.read_state().unwrap();
    assert!(state.active.is_none());
    assert!(state.pending.is_none());
}

#[test]
fn reading_under_lock_removes_only_abandoned_park_temporary_files() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    std::fs::create_dir_all(&item.reflection_dir).unwrap();
    std::fs::write(item.reflection_dir.join("park.json.tmp-old"), "partial").unwrap();
    std::fs::write(item.reflection_dir.join("other.tmp-keep"), "keep").unwrap();
    std::fs::create_dir(item.reflection_dir.join("park.json.tmp-directory")).unwrap();

    item.store.read_state().unwrap();

    assert!(!item.reflection_dir.join("park.json.tmp-old").exists());
    assert!(item.reflection_dir.join("other.tmp-keep").exists());
    assert!(item.reflection_dir.join("park.json.tmp-directory").is_dir());
}
