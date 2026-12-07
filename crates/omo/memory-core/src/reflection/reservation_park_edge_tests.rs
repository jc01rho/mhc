//! Reservation gate cases from `reflection/reservation-park.test.ts`.

use super::*;
use crate::reflection::{ReflectionEvent, ReservationDecision};

#[test]
fn legacy_direct_reservation_keeps_its_previous_result_contract() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let park = apply_reflection_park_failure(
        &ReflectionParkState::default(),
        "older",
        "2026-09-15T06:00:00.000Z",
        &failure(true),
    );
    ReflectionParkFile::new(&item.reflection_dir)
        .write(&park)
        .unwrap();
    let automatic = request(&item.journal, ReflectionTrigger::StepCount);

    let legacy = item.store.try_reserve(automatic.clone(), None).unwrap();

    assert_eq!(legacy.status, "active");
    assert_eq!(item.store.read_park(None).unwrap(), park);
    assert!(matches!(
        item.store.try_reserve_with_park(automatic, None).unwrap(),
        ReservationDecision::Parked { .. }
    ));
}

#[test]
fn parked_evaluation_does_not_capture_a_snapshot_or_mint_a_run() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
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

    let result = item
        .store
        .evaluate_with_park("conversation-a", ReflectionEvent::Settled { success: true })
        .unwrap();

    assert!(matches!(result, Some(ReservationDecision::Parked { .. })));
    assert_eq!(
        item.journal.get_state().unwrap().last_reflection_started_at,
        before.last_reflection_started_at
    );
    assert_eq!(item.next_id.load(Ordering::SeqCst), 0);
    assert!(item.store.read_state().unwrap().active.is_none());
}

#[test]
fn promotion_of_a_due_pending_probe_records_the_probe_time() {
    let temp = TempDir::new().unwrap();
    let item = fixture(&temp);
    let automatic = request(&item.journal, ReflectionTrigger::StepCount);
    let active = item.store.try_reserve(automatic.clone(), None).unwrap();
    let pending = item.store.try_reserve(automatic.clone(), None).unwrap();
    item.store
        .defer_completion(&active.run.run_id, ReflectionOutcome::Failed)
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
    item.now.fetch_add(6 * 60 * 60_000, Ordering::SeqCst);

    let promoted = item.store.promote_pending(None).unwrap().unwrap();

    assert_eq!(promoted.run_id, pending.run.run_id);
    assert_eq!(
        item.store.read_park(None).unwrap().last_probe_at.as_deref(),
        Some("2026-09-15T12:00:00.000Z")
    );
    assert!(matches!(
        item.store.try_reserve_with_park(automatic, None).unwrap(),
        ReservationDecision::Parked { .. }
    ));
}
