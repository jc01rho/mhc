//! omo packages/account-core/src/keychain-helper/recovery.ts: the 3.4 table, one locked section
//! converging whatever an interrupted migration left.

use super::client::{HelperCall, HelperReply, HelperVerb};

/// The names one `read` reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationNames {
    pub original: bool,
    pub staging: bool,
    pub old: bool,
    pub old_slots: Vec<u8>,
}

/// `<A>.old` is slot 0; retired copies rotate through `<A>.old.1` ... `<A>.old.7` (RULING-73).
pub const OLD_SLOT_COUNT: u8 = 8;

/// `slot === 0 ? "<A>.old" : "<A>.old.<slot>"`.
#[must_use]
pub fn old_slot_name(account: &str, slot: u8) -> String {
    if slot == 0 {
        format!("{account}.old")
    } else {
        format!("{account}.old.{slot}")
    }
}

/// One convergent action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStep {
    Promote,
    RemoveStaging,
    DeleteOld,
}

/// The 3.4 table: what one locked section does for each leftover of an interrupted migration.
/// Renames only, never interactive, and `.old` is never renamed back: an `.old` with no original
/// and no staging means signed out.
#[must_use]
pub fn recovery_plan(names: &MigrationNames) -> Vec<RecoveryStep> {
    if !names.original && names.staging {
        return if names.old {
            vec![RecoveryStep::Promote, RecoveryStep::DeleteOld]
        } else {
            vec![RecoveryStep::Promote]
        };
    }
    if !names.original && names.old {
        return vec![RecoveryStep::DeleteOld];
    }
    if names.original && names.staging {
        return if names.old {
            vec![RecoveryStep::RemoveStaging, RecoveryStep::DeleteOld]
        } else {
            vec![RecoveryStep::RemoveStaging]
        };
    }
    if names.original && names.old {
        return vec![RecoveryStep::DeleteOld];
    }
    Vec::new()
}

/// The occupied old slots; a helper that predates `oldSlots` has only slot 0 (`.old`).
#[must_use]
pub fn old_slots_of(reply: &HelperReply) -> Vec<u8> {
    if let Some(slots) = reply
        .present
        .as_ref()
        .and_then(|present| present.old_slots.clone())
    {
        return slots;
    }
    if reply.present.as_ref().is_some_and(|present| present.old) {
        return vec![0];
    }
    Vec::new()
}

/// The names present, from one `read` reply (its `present` field comes from silent attribute reads).
#[must_use]
pub fn names_from_read(reply: &HelperReply) -> MigrationNames {
    let original =
        reply.owned == Some(false) || (reply.owned == Some(true) && reply.recover != Some(true));
    MigrationNames {
        original,
        staging: reply
            .present
            .as_ref()
            .is_some_and(|present| present.staging),
        old: reply.present.as_ref().is_some_and(|present| present.old),
        old_slots: old_slots_of(reply),
    }
}

/// One helper call, as the recovery steps need it.
pub type HelperCaller<'a> = dyn Fn(HelperCall) -> Result<HelperReply, String> + 'a;

/// Deletes one retired copy with whichever identity can: the helper when it can read it, otherwise
/// this process's own identity (a decrypt-list member deletes silently, m9). A copy neither can
/// delete is left; it holds a single-use token that the next refresh retires.
pub fn delete_old<H, D>(name: &str, helper: &H, delete_own: &D) -> bool
where
    H: Fn(HelperCall) -> Result<HelperReply, String>,
    D: Fn(&str) -> bool,
{
    let removed = helper(HelperCall::new(HelperVerb::Remove, name));
    if removed.is_ok_and(|reply| reply.is_ok()) {
        return true;
    }
    delete_own(name)
}

/// Clears every retired slot that is present and that some identity here can delete, returning the names that stayed.
/// Every slot is attempted, as upstream's accumulating loop does, so one slot this process may not delete never hides
/// the rest.
pub fn delete_old_slots<H, D>(
    account: &str,
    slots: &[u8],
    helper: &H,
    delete_own: &D,
) -> Vec<String>
where
    H: Fn(HelperCall) -> Result<HelperReply, String>,
    D: Fn(&str) -> bool,
{
    let mut uncleared = Vec::new();
    for slot in slots {
        let name = old_slot_name(account, *slot);
        if !delete_old(&name, helper, delete_own) {
            uncleared.push(name);
        }
    }
    uncleared
}

/// What one recovery section did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecoveryOutcome {
    pub applied: Vec<RecoveryStep>,
    pub failed: Option<RecoveryStep>,
    /// Retired copies the deletion step could not remove. Upstream records that step as not applied and says nothing
    /// more, which leaves a caller unable to tell "nothing to clean up" from "an old credential is still there".
    pub uncleared: Vec<String>,
}

/// Runs the 3.4 plan. A failed step stops the section except `delete-old`, whose leftovers are
/// merely retried by the next refresh.
pub fn run_recovery<H, D>(
    account: &str,
    names: &MigrationNames,
    helper: &H,
    delete_own_old: &D,
) -> RecoveryOutcome
where
    H: Fn(HelperCall) -> Result<HelperReply, String>,
    D: Fn(&str) -> bool,
{
    let mut outcome = RecoveryOutcome::default();
    for step in recovery_plan(names) {
        let ok = match step {
            RecoveryStep::Promote => helper(HelperCall::new(HelperVerb::Promote, account))
                .is_ok_and(|reply| reply.is_ok()),
            RecoveryStep::RemoveStaging => {
                let staging = format!("{account}.staging");
                helper(HelperCall::new(HelperVerb::Remove, staging))
                    .is_ok_and(|reply| reply.is_ok())
            }
            RecoveryStep::DeleteOld => {
                outcome.uncleared =
                    delete_old_slots(account, &names.old_slots, helper, delete_own_old);
                outcome.uncleared.is_empty()
            }
        };
        if !ok && step != RecoveryStep::DeleteOld {
            outcome.failed = Some(step);
            return outcome;
        }
        if ok {
            outcome.applied.push(step);
        }
    }
    outcome
}
