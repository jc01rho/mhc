//! omo packages/account-core/src/keychain-helper/migration.ts: stage -> retire -> promote, the
//! copy that moves a value this process may migrate to a helper it owns.

use super::client::{HelperCall, HelperReply, HelperVerb};
use super::recovery::{delete_old, old_slot_name};

/// Where the value about to be migrated came from; anything else is never migrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationSource {
    OwnIdentity,
    OwnedUnmarked,
    Approved,
}

/// What the migration did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationOutcome {
    Migrated { old_deleted: bool },
    Skipped { old_slots_full: bool },
    Failed { step: MigrationStep },
}

/// The step that failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationStep {
    Stage,
    Retire,
    Promote,
}

/// stage -> retire (`<A>` -> its first free `.old` slot) -> promote (staging -> `<A>`) -> delete that
/// slot, so at every instant `<A>`, `<A>.staging` or `<A>.old` holds the current value. It never
/// fails for a keychain refusal: the caller prints one notice and its section continues with the
/// value it already read; 3.4 recovery converges whatever is left.
pub fn migrate<H, D>(
    account: &str,
    value: &str,
    source: Option<MigrationSource>,
    helper: &H,
    delete_own_old: &D,
) -> MigrationOutcome
where
    H: Fn(HelperCall) -> Result<HelperReply, String>,
    D: Fn(&str) -> bool,
{
    let Some(source) = source else {
        return MigrationOutcome::Skipped {
            old_slots_full: false,
        };
    };
    let _ = source;
    let staged = HelperCall::new(HelperVerb::Stage, account).with_value(value);
    if !helper(staged).is_ok_and(|reply| reply.is_ok()) {
        return MigrationOutcome::Failed {
            step: MigrationStep::Stage,
        };
    }
    let retired = helper(HelperCall::new(HelperVerb::Retire, account));
    let Ok(retired) = retired else {
        return MigrationOutcome::Failed {
            step: MigrationStep::Retire,
        };
    };
    // A helper that predates the eight slots answers `skipped` when its one `.old` slot is taken,
    // and no `slot` on success.
    let old_slots_full = (retired.error == Some(super::client::HelperError::Exists)
        && retired.reason.as_deref() == Some("old-slots-full"))
        || (retired.ok == Some(true) && retired.skipped == Some(true));
    if old_slots_full {
        let staging = format!("{account}.staging");
        let _ = helper(HelperCall::new(HelperVerb::Remove, staging));
        return MigrationOutcome::Skipped {
            old_slots_full: true,
        };
    }
    if retired.ok != Some(true) {
        return MigrationOutcome::Failed {
            step: MigrationStep::Retire,
        };
    }
    let slot = retired.slot.unwrap_or(0);
    if !helper(HelperCall::new(HelperVerb::Promote, account)).is_ok_and(|reply| reply.is_ok()) {
        return MigrationOutcome::Failed {
            step: MigrationStep::Promote,
        };
    }
    let old_deleted = delete_old(&old_slot_name(account, slot), helper, delete_own_old);
    MigrationOutcome::Migrated { old_deleted }
}
