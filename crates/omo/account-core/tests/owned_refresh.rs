#[path = "owned_refresh/proofs.rs"]
mod proofs;
#[path = "owned_refresh/support.rs"]
mod support;

use account_core::owned_refresh::OwnedRefreshError;
use account_core::refresh_attempt::REFRESH_SEND_BUDGET_MS;
use support::{Answer, World, credential, state};

#[test]
fn rotation_commits_only_after_the_successor_is_journaled() {
    let world = World::new();
    let result = world.run(Answer::Success).expect("refresh");
    let writes = world.writes.borrow();
    assert_eq!(
        writes.iter().map(state).collect::<Vec<_>>(),
        vec![
            Some("ready"),
            Some("sent_unknown"),
            Some("successor_received_uncommitted"),
            None,
        ]
    );
    assert_eq!(result.grant.token.refresh_token, "refresh-8");
    assert_eq!(*world.stored.borrow(), result);
    assert_eq!(world.sends.borrow().len(), 1);
}

#[test]
fn a_fresh_access_token_needs_no_write_or_rotation() {
    let world = World::new();
    world
        .stored
        .borrow_mut()
        .grant
        .token
        .access_token_expires_at = "2099-01-01T00:00:00Z".to_owned();
    let original = world.stored.borrow().clone();
    assert_eq!(world.run(Answer::Success).expect("fresh"), original);
    assert!(world.writes.borrow().is_empty());
    assert!(world.sends.borrow().is_empty());
}

#[test]
fn an_access_token_at_the_thirty_second_boundary_is_refreshed() {
    let expires = chrono::DateTime::parse_from_rfc3339("2035-01-01T00:00:00Z")
        .expect("fixture timestamp")
        .timestamp_millis();
    for (remaining, sends) in [(30_001_i64, 0_usize), (30_000_i64, 1_usize)] {
        let world = World::new();
        world
            .stored
            .borrow_mut()
            .grant
            .token
            .access_token_expires_at = "2035-01-01T00:00:00Z".to_owned();
        world
            .reading
            .borrow_mut()
            .as_mut()
            .expect("fixture clock")
            .wall_time_ms = expires - remaining;
        world.run(Answer::Success).expect("refresh decision");
        assert_eq!(world.sends.borrow().len(), sends, "{remaining}");
    }
}

#[test]
fn an_unanswered_rotation_reuses_the_original_attempt() {
    let world = World::new();
    assert!(matches!(
        world.run(Answer::Transport),
        Err(OwnedRefreshError::RecoveryPending { .. })
    ));
    let first = world.sends.borrow()[0].clone();
    world.advance(5_000);
    let result = world.run(Answer::Success).expect("retry");
    let sends = world.sends.borrow();
    assert_eq!(sends.len(), 2);
    assert_eq!(sends[0].idempotency_key, sends[1].idempotency_key);
    assert_eq!(sends[1].deadline, first.deadline);
    assert_eq!(result.grant.token.refresh_token, "refresh-8");
}

#[test]
fn an_expired_recovery_attempt_is_not_sent_again() {
    let world = World::new();
    assert!(matches!(
        world.run(Answer::Transport),
        Err(OwnedRefreshError::RecoveryPending { .. })
    ));
    let original = world.stored.borrow().clone();
    let writes = world.writes.borrow().len();
    world.advance(REFRESH_SEND_BUDGET_MS);
    assert!(matches!(
        world.run(Answer::Success),
        Err(OwnedRefreshError::RecoveryExhausted)
    ));
    assert_eq!(world.sends.borrow().len(), 1);
    assert_eq!(world.writes.borrow().len(), writes);
    assert_eq!(*world.stored.borrow(), original);
}

#[test]
fn a_failed_journal_write_never_sends_a_refresh() {
    let world = World::new();
    world.fail_write.set(Some(1));
    assert!(matches!(
        world.run(Answer::Success),
        Err(OwnedRefreshError::Storage("synthetic store failure"))
    ));
    assert!(world.sends.borrow().is_empty());
    assert_eq!(*world.stored.borrow(), credential());
}

#[test]
fn a_delayed_journal_is_rechecked_before_sending() {
    let world = World::new();
    world.expire_after_write.set(Some(2));
    assert!(matches!(
        world.run(Answer::Success),
        Err(OwnedRefreshError::RecoveryExhausted)
    ));
    assert!(world.sends.borrow().is_empty());
    assert_eq!(state(&world.stored.borrow()), Some("sent_unknown"));
}

#[test]
fn a_failed_successor_write_keeps_the_original_recovery_key() {
    let world = World::new();
    world.fail_write.set(Some(4));
    assert!(matches!(
        world.run(Answer::Success),
        Err(OwnedRefreshError::Storage("synthetic store failure"))
    ));
    assert_eq!(
        state(&world.stored.borrow()),
        Some("successor_received_uncommitted")
    );
    assert_eq!(world.stored.borrow().grant.token.refresh_token, "refresh-7");
    let original_key = world.sends.borrow()[0].idempotency_key.clone();
    let result = world.run(Answer::Success).expect("retry");
    assert_eq!(world.sends.borrow()[1].idempotency_key, original_key);
    assert_eq!(result.grant.token.refresh_token, "refresh-8");
}

#[test]
fn terminal_refusals_exhaust_the_attempt_without_publishing_a_successor() {
    for (code, status, revoked) in [
        ("unauthorized", 401, false),
        ("invalid_grant", 400, false),
        ("account_deleted", 410, true),
        ("reauth_required", 401, true),
        ("device_revoked", 401, true),
        ("client_upgrade_required", 400, false),
        ("writer_floor_mismatch", 400, false),
        ("refresh_recovery_expired", 400, false),
    ] {
        let world = World::new();
        match world.run(Answer::Refused(code, status)) {
            Err(OwnedRefreshError::SessionEnded {
                code: actual,
                device_revoked,
            }) => {
                assert_eq!(actual.as_str(), code);
                assert_eq!(device_revoked, revoked, "{code}");
            }
            _ => panic!("{code} was not preserved as terminal"),
        }
        assert_eq!(state(&world.stored.borrow()), Some("exhausted"), "{code}");
        assert_eq!(
            world.stored.borrow().grant.token.refresh_token,
            "refresh-7",
            "{code}"
        );
    }
}

#[test]
fn transient_refusals_and_wrong_successors_keep_recovery_pending() {
    for answer in [
        Answer::Refused("invalid_request", 400),
        Answer::Refused("rate_limited", 429),
        Answer::Refused("unavailable", 503),
        Answer::Refused("unauthorized", 429),
        Answer::Refused("unauthorized", 500),
        Answer::WrongOwner,
        Answer::WrongGeneration,
        Answer::SameToken,
        Answer::WrongDevice,
        Answer::WrongFloor,
    ] {
        let world = World::new();
        assert!(matches!(
            world.run(answer),
            Err(OwnedRefreshError::RecoveryPending { .. })
        ));
        assert_eq!(state(&world.stored.borrow()), Some("sent_unknown"));
        assert_eq!(world.stored.borrow().grant.token.refresh_token, "refresh-7");
    }
}

#[test]
fn a_terminal_service_answer_wins_even_if_it_arrives_after_the_budget() {
    let world = World::new();
    assert!(matches!(
        world.run(Answer::Transport),
        Err(OwnedRefreshError::RecoveryPending { .. })
    ));
    match world.run(Answer::LateRefusal) {
        Err(OwnedRefreshError::SessionEnded {
            code,
            device_revoked,
        }) => {
            assert_eq!(code.as_str(), "reauth_required");
            assert!(device_revoked);
        }
        _ => panic!("terminal refusal was not preserved"),
    }
    assert_eq!(state(&world.stored.borrow()), Some("exhausted"));
}
