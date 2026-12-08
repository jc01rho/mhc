//! The ported cases of `recovery.test.ts` and `migration.test.ts` (#11262 design 3.3, 3.4).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use account_core::keychain_helper::client::{
    HelperCall, HelperError, HelperPresent, HelperReply, HelperVerb,
};
use account_core::keychain_helper::migration::{
    MigrationOutcome, MigrationSource, MigrationStep, migrate,
};
use account_core::keychain_helper::recovery::{
    MigrationNames, RecoveryStep, delete_old_slots, names_from_read, old_slots_of, recovery_plan,
    run_recovery,
};

const ACCOUNT: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

/// The name a scripted answer is looked up by: the verb's wire name and the account's short name.
fn key(call: &HelperCall) -> String {
    let short = call
        .account
        .strip_prefix(ACCOUNT)
        .filter(|tail| !tail.is_empty())
        .unwrap_or("<A>");
    format!("{:?} {short}", call.verb)
}

/// A helper that answers from a table and records every call; a bare retire answers slot 0.
#[derive(Default)]
struct Scripted {
    replies: HashMap<String, HelperReply>,
    calls: RefCell<Vec<String>>,
}

impl Scripted {
    fn new(replies: &[(&str, HelperReply)]) -> Self {
        Self {
            replies: replies
                .iter()
                .map(|(name, reply)| ((*name).to_string(), reply.clone()))
                .collect(),
            calls: RefCell::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    /// The helper as the port sees it: a plain `Fn`, so a shared table needs no lock.
    fn run(&self, call: HelperCall) -> Result<HelperReply, String> {
        let name = key(&call);
        self.calls.borrow_mut().push(name.clone());
        if let Some(reply) = self.replies.get(&name) {
            return Ok(reply.clone());
        }
        Ok(if call.verb == HelperVerb::Retire {
            HelperReply {
                ok: Some(true),
                slot: Some(0),
                ..HelperReply::default()
            }
        } else {
            HelperReply {
                ok: Some(true),
                ..HelperReply::default()
            }
        })
    }
}

fn names(original: bool, staging: bool, old: bool, slots: &[u8]) -> MigrationNames {
    MigrationNames {
        original,
        staging,
        old,
        old_slots: slots.to_vec(),
    }
}

fn present(staging: bool, old: bool, slots: Option<Vec<u8>>) -> Option<HelperPresent> {
    Some(HelperPresent {
        staging,
        old,
        old_slots: slots,
    })
}

fn reply(error: Option<HelperError>, reason: Option<&str>) -> HelperReply {
    HelperReply {
        error,
        reason: reason.map(str::to_string),
        ..HelperReply::default()
    }
}

fn migrate_own(scripted: &Scripted) -> MigrationOutcome {
    migrate(
        ACCOUNT,
        "value",
        Some(MigrationSource::OwnIdentity),
        &|call: HelperCall| scripted.run(call),
        &|_name: &str| false,
    )
}

#[test]
fn the_recovery_plan_converges_every_leftover_of_an_interrupted_migration() {
    assert_eq!(
        recovery_plan(&names(false, true, true, &[0])),
        vec![RecoveryStep::Promote, RecoveryStep::DeleteOld]
    );
    assert_eq!(
        recovery_plan(&names(false, true, false, &[])),
        vec![RecoveryStep::Promote]
    );
    assert_eq!(
        recovery_plan(&names(false, false, true, &[0])),
        vec![RecoveryStep::DeleteOld]
    );
    assert_eq!(
        recovery_plan(&names(true, true, false, &[])),
        vec![RecoveryStep::RemoveStaging]
    );
    assert_eq!(
        recovery_plan(&names(true, false, true, &[0])),
        vec![RecoveryStep::DeleteOld]
    );
    assert!(recovery_plan(&names(true, false, false, &[])).is_empty());
    assert!(recovery_plan(&names(false, false, false, &[])).is_empty());
}

#[test]
fn a_recover_answer_means_there_is_no_original() {
    let recovered = names_from_read(&HelperReply {
        owned: Some(true),
        recover: Some(true),
        present: present(true, true, Some(vec![0])),
        ..HelperReply::default()
    });
    assert_eq!(recovered, names(false, true, true, &[0]));
    let not_owned = names_from_read(&HelperReply {
        owned: Some(false),
        present: present(false, true, Some(vec![0, 3])),
        ..HelperReply::default()
    });
    assert_eq!(not_owned, names(true, false, true, &[0, 3]));
    let missing = names_from_read(&HelperReply {
        missing: Some(true),
        present: present(false, false, Some(vec![])),
        ..HelperReply::default()
    });
    assert_eq!(missing, names(false, false, false, &[]));
}

#[test]
fn a_retired_copy_the_helper_cannot_read_is_deleted_by_this_process() {
    let scripted = Scripted::new(&[("Remove .old", reply(Some(HelperError::NotOwned), None))]);
    let own_deletes = Cell::new(0_u32);
    let outcome = run_recovery(
        ACCOUNT,
        &names(true, false, true, &[0]),
        &|call: HelperCall| scripted.run(call),
        &|_name: &str| {
            own_deletes.set(own_deletes.get() + 1);
            own_deletes.get() > 0
        },
    );
    assert_eq!(scripted.calls(), vec!["Remove .old".to_string()]);
    assert_eq!(own_deletes.get(), 1);
    assert_eq!(
        outcome.uncleared,
        Vec::<String>::new(),
        "the helper removed the copy, so nothing survives"
    );
    assert_eq!(outcome.applied, vec![RecoveryStep::DeleteOld]);
    assert_eq!(outcome.failed, None);
}

#[test]
fn a_migratable_value_is_staged_retired_promoted_then_its_slot_deleted_in_that_order() {
    let scripted = Scripted::new(&[]);
    assert_eq!(
        migrate_own(&scripted),
        MigrationOutcome::Migrated { old_deleted: true }
    );
    assert_eq!(
        scripted.calls(),
        vec![
            "Stage <A>".to_string(),
            "Retire <A>".to_string(),
            "Promote <A>".to_string(),
            "Remove .old".to_string(),
        ]
    );
}

#[test]
fn a_non_owned_old_slot_makes_retire_take_the_next_one() {
    let scripted = Scripted::new(&[(
        "Retire <A>",
        HelperReply {
            ok: Some(true),
            slot: Some(1),
            ..HelperReply::default()
        },
    )]);
    assert_eq!(
        migrate_own(&scripted),
        MigrationOutcome::Migrated { old_deleted: true }
    );
    assert_eq!(
        scripted.calls().last().map(String::as_str),
        Some("Remove .old.1")
    );
}

#[test]
fn every_retire_slot_taken_removes_staging_and_names_the_full_slots() {
    let scripted = Scripted::new(&[(
        "Retire <A>",
        reply(Some(HelperError::Exists), Some("old-slots-full")),
    )]);
    assert_eq!(
        migrate_own(&scripted),
        MigrationOutcome::Skipped {
            old_slots_full: true
        }
    );
    assert_eq!(
        scripted.calls(),
        vec![
            "Stage <A>".to_string(),
            "Retire <A>".to_string(),
            "Remove .staging".to_string(),
        ]
    );
}

#[test]
fn a_helper_released_before_the_eight_slots_retires_into_slot_zero() {
    let scripted = Scripted::new(&[(
        "Retire <A>",
        HelperReply {
            ok: Some(true),
            ..HelperReply::default()
        },
    )]);
    assert_eq!(
        migrate_own(&scripted),
        MigrationOutcome::Migrated { old_deleted: true }
    );
    assert_eq!(
        scripted.calls().last().map(String::as_str),
        Some("Remove .old")
    );
}

#[test]
fn a_skipped_retire_removes_staging_and_promotes_nothing() {
    let scripted = Scripted::new(&[(
        "Retire <A>",
        HelperReply {
            ok: Some(true),
            skipped: Some(true),
            ..HelperReply::default()
        },
    )]);
    assert_eq!(
        migrate_own(&scripted),
        MigrationOutcome::Skipped {
            old_slots_full: true
        }
    );
    assert_eq!(
        scripted.calls(),
        vec![
            "Stage <A>".to_string(),
            "Retire <A>".to_string(),
            "Remove .staging".to_string(),
        ]
    );
}

#[test]
fn an_older_helpers_old_item_is_slot_zero() {
    let older = HelperReply {
        present: present(false, true, None),
        ..HelperReply::default()
    };
    assert_eq!(old_slots_of(&older), vec![0]);
    let absent = HelperReply {
        present: present(false, false, None),
        ..HelperReply::default()
    };
    assert!(old_slots_of(&absent).is_empty());
    let listed = HelperReply {
        present: present(false, true, Some(vec![0, 3])),
        ..HelperReply::default()
    };
    assert_eq!(old_slots_of(&listed), vec![0, 3]);
}

#[test]
fn retired_copies_in_two_slots_are_both_removed() {
    let scripted = Scripted::new(&[]);
    let outcome = run_recovery(
        ACCOUNT,
        &names(true, false, true, &[0, 3]),
        &|call: HelperCall| scripted.run(call),
        &|_name: &str| false,
    );
    assert_eq!(
        scripted.calls(),
        vec!["Remove .old".to_string(), "Remove .old.3".to_string()]
    );
    assert_eq!(outcome.applied, vec![RecoveryStep::DeleteOld]);
    assert_eq!(outcome.failed, None);
}

#[test]
fn a_value_whose_source_is_not_migratable_is_never_called_for() {
    let scripted = Scripted::new(&[]);
    let outcome = migrate(
        ACCOUNT,
        "value",
        None,
        &|call: HelperCall| scripted.run(call),
        &|_name: &str| true,
    );
    assert_eq!(
        outcome,
        MigrationOutcome::Skipped {
            old_slots_full: false
        }
    );
    assert!(scripted.calls().is_empty());
}

#[test]
fn every_migratable_source_runs_the_full_sequence() {
    for source in [
        MigrationSource::OwnIdentity,
        MigrationSource::OwnedUnmarked,
        MigrationSource::Approved,
    ] {
        let scripted = Scripted::new(&[]);
        let outcome = migrate(
            ACCOUNT,
            "value",
            Some(source),
            &|call: HelperCall| scripted.run(call),
            &|_name: &str| false,
        );
        assert!(matches!(outcome, MigrationOutcome::Migrated { .. }));
        assert_eq!(
            scripted.calls().first().map(String::as_str),
            Some("Stage <A>")
        );
    }
}

#[test]
fn a_failed_step_stops_the_migration_and_is_named() {
    for (name, step) in [
        ("Stage", MigrationStep::Stage),
        ("Retire", MigrationStep::Retire),
        ("Promote", MigrationStep::Promote),
    ] {
        let key = format!("{name} <A>");
        let scripted = Scripted::new(&[(key.as_str(), reply(Some(HelperError::Store), None))]);
        assert_eq!(migrate_own(&scripted), MigrationOutcome::Failed { step });
        assert_eq!(scripted.calls().last(), Some(&key));
    }
}

#[test]
fn a_helper_that_answers_nothing_fails_where_it_stopped() {
    let calls = RefCell::new(Vec::new());
    let helper = |call: HelperCall| {
        calls.borrow_mut().push(key(&call));
        Err("the helper did not answer".to_string())
    };
    let outcome = migrate(
        ACCOUNT,
        "value",
        Some(MigrationSource::OwnIdentity),
        &helper,
        &|_name: &str| false,
    );
    assert_eq!(
        outcome,
        MigrationOutcome::Failed {
            step: MigrationStep::Stage
        }
    );
    assert_eq!(calls.borrow().as_slice(), ["Stage <A>".to_string()]);
}

#[test]
fn every_retired_slot_is_attempted_even_when_an_earlier_one_cannot_be_deleted() {
    let attempts = RefCell::new(Vec::new());
    let helper = |call: HelperCall| {
        attempts.borrow_mut().push(call.account.clone());
        Err("the helper did not answer".to_string())
    };
    let own = |name: &str| name.ends_with(".old.2");
    assert_eq!(
        delete_old_slots(ACCOUNT, &[0, 1, 2], &helper, &own),
        [format!("{ACCOUNT}.old"), format!("{ACCOUNT}.old.1")]
    );
    assert_eq!(
        attempts.borrow().as_slice(),
        [
            format!("{ACCOUNT}.old"),
            format!("{ACCOUNT}.old.1"),
            format!("{ACCOUNT}.old.2")
        ]
    );
}

#[test]
fn a_slot_that_neither_identity_can_delete_is_reported() {
    let helper = |_call: HelperCall| Err("the helper did not answer".to_string());
    let own = |_name: &str| false;
    assert_eq!(
        delete_old_slots(ACCOUNT, &[0, 3], &helper, &own),
        [format!("{ACCOUNT}.old"), format!("{ACCOUNT}.old.3")]
    );
}

#[test]
fn a_slot_deleted_by_this_process_still_lets_the_others_be_cleared() {
    let helper = |_call: HelperCall| Err("the helper did not answer".to_string());
    let own = |_name: &str| true;
    assert!(delete_old_slots(ACCOUNT, &[0, 1, 2], &helper, &own).is_empty());
}
