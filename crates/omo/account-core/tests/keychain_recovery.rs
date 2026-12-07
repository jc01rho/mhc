use std::future::ready;
use std::sync::{Arc, Mutex};

use account_core::keychain_helper::client::{
    HelperCall, HelperError, HelperReply, HelperVerb, OldSlot,
};
use account_core::keychain_helper::recovery::{
    MigrationNames, RecoveryStep, UnclearedCopy, delete_old_slots, names_from_read, old_slot_name,
    old_slots_of, recovery_plan, run_recovery,
};

fn names(original: bool, staging: bool, old: bool) -> MigrationNames {
    MigrationNames {
        original,
        staging,
        old,
        old_slots: if old { vec![OldSlot::ZERO] } else { Vec::new() },
    }
}

#[test]
fn recovery_plan_never_restores_a_retired_credential() {
    use RecoveryStep::{DeleteOld, Promote, RemoveStaging};

    let cases = [
        (names(false, false, false), vec![]),
        (names(false, false, true), vec![DeleteOld]),
        (names(false, true, false), vec![Promote]),
        (names(false, true, true), vec![Promote, DeleteOld]),
        (names(true, false, false), vec![]),
        (names(true, false, true), vec![DeleteOld]),
        (names(true, true, false), vec![RemoveStaging]),
        (names(true, true, true), vec![RemoveStaging, DeleteOld]),
    ];
    for (present, expected) in cases {
        assert_eq!(recovery_plan(&present), expected);
    }
}

#[test]
fn read_names_support_legacy_and_multiple_retired_slots() {
    let legacy: HelperReply = serde_json::from_str(
        r#"{"owned":true,"recover":true,"present":{"staging":true,"old":true}}"#,
    )
    .expect("legacy reply");
    assert_eq!(
        names_from_read(&legacy),
        MigrationNames {
            original: false,
            staging: true,
            old: true,
            old_slots: vec![OldSlot::ZERO],
        }
    );
    let modern: HelperReply = serde_json::from_str(
        r#"{"owned":false,"present":{"staging":false,"old":true,"oldSlots":[0,3]}}"#,
    )
    .expect("modern reply");
    let slots = old_slots_of(&modern);
    assert!(names_from_read(&modern).original);
    assert_eq!(old_slot_name("account", slots[0]), "account.old");
    assert_eq!(old_slot_name("account", slots[1]), "account.old.3");
}

#[tokio::test]
async fn failed_promotion_stops_before_deleting_old_slots() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let helper_calls = Arc::clone(&calls);
    let mut helper = move |call: HelperCall| {
        helper_calls.lock().expect("calls").push(call.verb);
        ready(Ok(HelperReply {
            ok: Some(false),
            ..HelperReply::default()
        }))
    };
    let mut delete_own = |_name: String| ready(Ok::<bool, std::io::Error>(true));

    let result = run_recovery(
        "account",
        &names(false, true, true),
        &mut helper,
        &mut delete_own,
    )
    .await
    .expect("recovery");
    assert_eq!(result.applied, Vec::<RecoveryStep>::new());
    assert_eq!(result.failed, Some(RecoveryStep::Promote));
    assert_eq!(*calls.lock().expect("calls"), [HelperVerb::Promote]);
}

#[tokio::test]
async fn retired_slots_try_both_identities_and_continue_after_one_fails() {
    let helper_calls = Arc::new(Mutex::new(Vec::new()));
    let observed = Arc::clone(&helper_calls);
    let mut helper = move |call: HelperCall| {
        observed.lock().expect("calls").push(call.account.clone());
        ready(Ok(HelperReply {
            ok: Some(call.account.ends_with(".old.3")),
            ..HelperReply::default()
        }))
    };
    let own_calls = Arc::new(Mutex::new(Vec::new()));
    let observed_own = Arc::clone(&own_calls);
    let mut delete_own = move |name: String| {
        observed_own.lock().expect("own calls").push(name);
        ready(Ok::<bool, std::io::Error>(false))
    };
    let present = MigrationNames {
        original: true,
        staging: false,
        old: true,
        old_slots: vec![OldSlot::ZERO, OldSlot::try_from(3).expect("slot")],
    };

    let result = run_recovery("account", &present, &mut helper, &mut delete_own)
        .await
        .expect("recovery");
    assert!(result.applied.is_empty());
    assert_eq!(result.failed, None);
    assert_eq!(
        *helper_calls.lock().expect("calls"),
        ["account.old", "account.old.3"]
    );
    assert_eq!(*own_calls.lock().expect("own calls"), ["account.old"]);
    assert_eq!(
        result.uncleared,
        [UnclearedCopy {
            name: "account.old.3".to_owned(),
            own_error: None,
        }]
    );
}

#[tokio::test]
async fn helper_transport_failure_during_promotion_is_not_hidden() {
    let mut helper = |_call: HelperCall| ready(Err::<HelperReply, _>(HelperError::NoReply));
    let mut delete_own = |_name: String| ready(Ok::<bool, std::io::Error>(true));
    let result = run_recovery(
        "account",
        &names(false, true, false),
        &mut helper,
        &mut delete_own,
    )
    .await;
    assert!(matches!(result, Err(HelperError::NoReply)));
}

#[tokio::test]
async fn lost_lock_during_old_slot_deletion_stops_recovery() {
    for failure in 0..3 {
        let own_calls = Arc::new(Mutex::new(0));
        let observed = Arc::clone(&own_calls);
        let mut helper = move |_call: HelperCall| {
            let lost = Box::new(std::io::Error::other("lost lease"));
            let error = match failure {
                0 => HelperError::Handover(lost),
                1 => HelperError::Restore(lost),
                _ => HelperError::CallAndRestore {
                    call: Box::new(HelperError::NoReply),
                    restore: lost,
                },
            };
            ready(Err::<HelperReply, _>(error))
        };
        let mut delete_own = move |_name: String| {
            *observed.lock().expect("own calls") += 1;
            ready(Ok::<bool, std::io::Error>(true))
        };

        let result = run_recovery(
            "account",
            &names(true, false, true),
            &mut helper,
            &mut delete_own,
        )
        .await;
        assert!(matches!(
            result,
            Err(HelperError::Handover(_)
                | HelperError::Restore(_)
                | HelperError::CallAndRestore { .. })
        ));
        assert_eq!(*own_calls.lock().expect("own calls"), 0);
    }
}

/// A helper that never received the lock, or that gave it back before answering, leaves this process holding it,
/// so the alternate deletion is allowed there and only there.
#[tokio::test]
async fn alternate_deletion_runs_only_where_the_lock_is_still_ours() {
    let safe = [
        HelperError::Spawn(std::io::Error::other("no helper")),
        HelperError::MissingPid,
        HelperError::MissingPipe("stdin"),
        HelperError::Encode(serde_json::from_str::<HelperReply>("{").expect_err("syntax error")),
        HelperError::Io(std::io::Error::other("broken pipe")),
        HelperError::NoReply,
        HelperError::InvalidJson,
        HelperError::UnexpectedReply,
    ];
    for error in safe {
        let own_calls = Arc::new(Mutex::new(0));
        let observed = Arc::clone(&own_calls);
        let mut pending = Some(error);
        let mut helper = move |_call: HelperCall| {
            let error = pending.take().expect("the helper is called once");
            ready(Err::<HelperReply, _>(error))
        };
        let mut delete_own = move |_name: String| {
            *observed.lock().expect("own calls") += 1;
            ready(Ok::<bool, std::io::Error>(true))
        };
        let cleared = delete_old_slots("account", &[OldSlot::ZERO], &mut helper, &mut delete_own)
            .await
            .expect("alternate deletion");
        assert!(cleared.is_empty());
        assert_eq!(*own_calls.lock().expect("own calls"), 1);
    }
}

/// A lease that was never held and a task dropped after the handover both leave lock ownership unproven.
#[tokio::test]
async fn unexplained_lock_failures_never_reach_the_alternate_deletion() {
    let attempted = tokio::spawn(async { std::future::pending::<()>().await });
    attempted.abort();
    let unproven = [
        HelperError::LeaseRequired(HelperVerb::Remove),
        HelperError::Task(attempted.await.expect_err("cancelled task")),
    ];
    for error in unproven {
        let own_calls = Arc::new(Mutex::new(0));
        let observed = Arc::clone(&own_calls);
        let mut pending = Some(error);
        let mut helper = move |_call: HelperCall| {
            let error = pending.take().expect("the helper is called once");
            ready(Err::<HelperReply, _>(error))
        };
        let mut delete_own = move |_name: String| {
            *observed.lock().expect("own calls") += 1;
            ready(Ok::<bool, std::io::Error>(true))
        };
        let result = run_recovery(
            "account",
            &names(true, false, true),
            &mut helper,
            &mut delete_own,
        )
        .await;
        assert!(matches!(
            result,
            Err(HelperError::LeaseRequired(_) | HelperError::Task(_))
        ));
        assert_eq!(*own_calls.lock().expect("own calls"), 0);
    }
}

/// A copy that survives the alternate deletion is reported with the reason it could not go, so a caller learns that
/// an old credential is still present instead of reading a bare "false".
#[tokio::test]
async fn an_uncleared_copy_reports_why_the_alternate_deletion_failed() {
    let mut helper = |_call: HelperCall| {
        ready(Ok(HelperReply {
            ok: Some(false),
            ..HelperReply::default()
        }))
    };
    let mut delete_own = |_name: String| {
        ready(Err::<bool, std::io::Error>(std::io::Error::other(
            "the item is not in this identity's keychain",
        )))
    };
    let outcome = run_recovery(
        "account",
        &names(true, false, true),
        &mut helper,
        &mut delete_own,
    )
    .await
    .expect("recovery");
    assert!(outcome.applied.is_empty());
    assert_eq!(outcome.failed, None);
    assert_eq!(
        outcome.uncleared,
        [UnclearedCopy {
            name: "account.old".to_owned(),
            own_error: Some("the item is not in this identity's keychain".to_owned()),
        }]
    );
}

/// A reply that reports `old` with no slot list deletes nothing, so the deletion step is not reported as applied.
#[tokio::test]
async fn a_retired_flag_without_slots_does_not_claim_a_deletion() {
    let present = MigrationNames {
        original: true,
        staging: false,
        old: true,
        old_slots: Vec::new(),
    };
    assert!(recovery_plan(&present).is_empty());
    let mut helper = |_call: HelperCall| ready(Ok::<HelperReply, _>(HelperReply::default()));
    let mut delete_own = |_name: String| ready(Ok::<bool, std::io::Error>(true));
    let result = run_recovery("account", &present, &mut helper, &mut delete_own)
        .await
        .expect("recovery");
    assert!(result.applied.is_empty());
}
