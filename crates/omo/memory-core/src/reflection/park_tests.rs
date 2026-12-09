//! Behavioral cases from `reflection/park.test.ts`.

use serde_json::json;

use super::{
    ReflectionFailureSignal, ReflectionParkGate, ReflectionParkState,
    apply_reflection_park_failure, gate_reflection_request, mark_reflection_probe,
    parse_reflection_park_state,
};
use crate::reflection::machine::{DreamOrigin, ReflectionRequest, ReflectionTrigger};

fn request(trigger: ReflectionTrigger, origin: Option<DreamOrigin>) -> ReflectionRequest {
    ReflectionRequest {
        trigger,
        origin,
        conversation_ids: vec!["conversation".to_owned()],
        snapshots: Vec::new(),
        focus: None,
        recent_n: None,
        target_doc: None,
    }
}

fn failure(retryable: bool, definitive: bool) -> ReflectionFailureSignal {
    ReflectionFailureSignal {
        fingerprint: "spawn_failed:model".to_owned(),
        retryable,
        definitive,
        reason: Some("spawn_failed".to_owned()),
        detail: Some("model".to_owned()),
    }
}

#[test]
fn failure_thresholds_park_at_the_failure_that_crosses_them() {
    for (retryable, definitive, threshold) in [(false, false, 3), (true, false, 6), (true, true, 1)]
    {
        let mut state = ReflectionParkState::default();
        for index in 1..=threshold {
            state = apply_reflection_park_failure(
                &state,
                &format!("run-{index}"),
                "2026-09-15T06:00:00.000Z",
                &failure(retryable, definitive),
            );
            assert_eq!(state.parked_at.is_some(), index == threshold);
        }
        assert_eq!(
            state.last_failure.as_ref().map(|item| &item.run_id),
            Some(&format!("run-{threshold}"))
        );
        assert_eq!(
            state.first_failure_at.as_deref(),
            Some("2026-09-15T06:00:00.000Z")
        );
        assert_eq!(state.parked_at.as_deref(), Some("2026-09-15T06:00:00.000Z"));
    }
}

#[test]
fn parked_automatic_requests_wait_until_probe_while_manual_requests_pass() {
    let parked = apply_reflection_park_failure(
        &ReflectionParkState::default(),
        "run-1",
        "2026-09-15T06:00:00.000Z",
        &failure(false, true),
    );
    let automatic = request(ReflectionTrigger::StepCount, None);
    let manual = request(ReflectionTrigger::Manual, None);
    let manual_dream = request(ReflectionTrigger::Dream, Some(DreamOrigin::Manual));
    let automatic_dream = request(ReflectionTrigger::Dream, Some(DreamOrigin::Idle));
    for item in [&automatic, &automatic_dream] {
        assert_eq!(
            gate_reflection_request(&parked, item, "2026-09-15T11:59:59.999Z").unwrap(),
            ReflectionParkGate::Parked {
                next_probe_at: "2026-09-15T12:00:00.000Z".to_owned()
            }
        );
    }
    for item in [&manual, &manual_dream] {
        assert_eq!(
            gate_reflection_request(&parked, item, "2026-09-15T06:00:00.000Z").unwrap(),
            ReflectionParkGate::Open
        );
    }
    assert_eq!(
        gate_reflection_request(&parked, &automatic, "2026-09-15T12:00:00.000Z").unwrap(),
        ReflectionParkGate::Probe
    );
    let probed = mark_reflection_probe(&parked, "2026-09-15T12:00:00.000Z");
    assert_eq!(
        gate_reflection_request(&probed, &automatic, "2026-09-15T12:00:01.000Z").unwrap(),
        ReflectionParkGate::Parked {
            next_probe_at: "2026-09-15T18:00:00.000Z".to_owned()
        }
    );
}

#[test]
fn another_failure_preserves_the_original_park_and_bounds_detail() {
    let mut signal = failure(false, true);
    let parked = apply_reflection_park_failure(
        &ReflectionParkState::default(),
        "run-1",
        "2026-09-15T06:00:00.000Z",
        &signal,
    );
    signal.detail = Some("x".repeat(600));
    let next = apply_reflection_park_failure(&parked, "run-2", "2026-09-15T12:00:00.000Z", &signal);
    assert_eq!(next.parked_at, parked.parked_at);
    assert_eq!(next.streak, 2.0);
    assert_eq!(
        next.last_failure.and_then(|item| item.detail),
        Some("x".repeat(512))
    );
}

#[test]
fn persisted_park_state_validates_fields_and_keeps_integer_json() {
    let valid = json!({
        "version": 1,
        "streak": 3,
        "firstFailureAt": "2026-09-15T06:00:00.000Z",
        "parkedAt": "2026-09-15T06:00:00.000Z",
        "lastFailure": {
            "runId": "run-3",
            "at": "2026-09-15T06:00:00.000Z",
            "fingerprint": "spawn_failed:model",
            "retryable": false
        }
    });
    let parsed = parse_reflection_park_state(&valid).unwrap();
    assert_eq!(serde_json::to_value(parsed).unwrap(), valid);
    for invalid in [
        json!(42),
        json!({"version": 2, "streak": 0}),
        json!({"version": 1, "streak": -1}),
        json!({"version": 1, "streak": 1.5}),
        json!({"version": 1, "streak": 3, "parkedAt": null}),
        json!({"version": 1, "streak": 3, "lastFailure": {"runId": "run"}}),
    ] {
        assert!(parse_reflection_park_state(&invalid).is_err(), "{invalid}");
    }
    assert!(parse_reflection_park_state(&json!({"version": 1, "streak": 1e20})).is_ok());
}
