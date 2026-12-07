use account_core::owned_refresh::OwnedRefreshError;
use account_core::refresh_attempt::{REFRESH_SEND_BUDGET_MS, new_refresh_attempt};

use super::support::{Answer, ORIGIN, World};

#[test]
fn missing_or_malformed_recovery_proof_never_sends() {
    for proof in [None, Some(serde_json::json!({"idempotencyKey": "bad"}))] {
        let world = World::new();
        {
            let mut stored = world.stored.borrow_mut();
            stored.refresh_state = Some("uncertain".to_owned());
            stored.refresh_attempt = proof;
        }
        let original = world.stored.borrow().clone();
        assert!(matches!(
            world.run(Answer::Success),
            Err(OwnedRefreshError::RecoveryExhausted)
        ));
        assert!(world.sends.borrow().is_empty());
        assert!(world.writes.borrow().is_empty());
        assert_eq!(*world.stored.borrow(), original);
    }
}

#[test]
fn invalid_recovery_proofs_preserve_the_journal_without_sending() {
    for problem in [
        "origin",
        "token",
        "generation",
        "owner",
        "key",
        "deadline",
        "boot",
        "expired",
        "exhausted",
        "rollback",
        "sleep",
    ] {
        let world = World::new();
        let current = world.stored.borrow().clone();
        let first = world.reading.borrow().clone().expect("fixture clock");
        let owner = current.grant.owner.as_ref().expect("fixture owner");
        let attempt = new_refresh_attempt(
            ORIGIN,
            owner,
            &current.grant.token.refresh_token,
            &first,
            "A".repeat(43),
        );
        let mut raw = serde_json::to_value(attempt).expect("fixture journal");
        match problem {
            "origin" => raw["origin"] = serde_json::json!("https://other.example.com"),
            "token" => raw["refreshTokenHash"] = serde_json::json!("0".repeat(64)),
            "generation" => raw["owner"]["generation"] = serde_json::json!(8),
            "owner" => raw["owner"]["ownerHandle"] = serde_json::json!("other"),
            "key" => raw["idempotencyKey"] = serde_json::json!("bad"),
            "deadline" => raw["deadline"] = serde_json::json!(first.wall_time_ms + 1),
            "boot" => {
                world.reading.borrow_mut().as_mut().expect("clock").boot_id = "boot-b".to_owned();
            }
            "expired" => world.advance(REFRESH_SEND_BUDGET_MS),
            "exhausted" => raw["state"] = serde_json::json!("exhausted"),
            "rollback" => {
                world
                    .reading
                    .borrow_mut()
                    .as_mut()
                    .expect("clock")
                    .wall_time_ms -= 1;
            }
            "sleep" => {
                let mut reading = world.reading.borrow_mut();
                let reading = reading.as_mut().expect("clock");
                reading.wall_time_ms += 10_000;
                reading.continuous_time_ms += 120_000.0;
            }
            _ => unreachable!("fixture case"),
        }
        {
            let mut stored = world.stored.borrow_mut();
            stored.refresh_state = Some("uncertain".to_owned());
            stored.refresh_attempt = Some(raw);
        }
        let original = world.stored.borrow().clone();
        assert!(
            matches!(
                world.run(Answer::Success),
                Err(OwnedRefreshError::RecoveryExhausted)
            ),
            "{problem}"
        );
        assert!(world.sends.borrow().is_empty(), "{problem}");
        assert!(world.writes.borrow().is_empty(), "{problem}");
        assert_eq!(*world.stored.borrow(), original, "{problem}");
    }
}

#[test]
fn a_missing_clock_fails_closed() {
    let world = World::new();
    *world.reading.borrow_mut() = None;
    assert!(matches!(
        world.run(Answer::Success),
        Err(OwnedRefreshError::RecoveryExhausted)
    ));
    assert!(world.sends.borrow().is_empty());
    assert!(world.writes.borrow().is_empty());
}
