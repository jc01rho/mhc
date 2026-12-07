//! omo `packages/account-core/src/keychain-helper/recovery.ts`.

use std::future::Future;

use super::client::{HelperCall, HelperError, HelperReply, HelperVerb, OldSlot};

pub use super::client::OLD_SLOT_COUNT;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MigrationNames {
    pub original: bool,
    pub staging: bool,
    pub old: bool,
    pub old_slots: Vec<OldSlot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStep {
    Promote,
    RemoveStaging,
    DeleteOld,
}

pub fn old_slot_name(account: &str, slot: OldSlot) -> String {
    if slot == OldSlot::ZERO {
        format!("{account}.old")
    } else {
        format!("{account}.old.{}", slot.index())
    }
}

pub fn recovery_plan(names: &MigrationNames) -> Vec<RecoveryStep> {
    // The plan follows the retired slots that are actually present, so a reply that reports `old` with an empty slot
    // list never reports a deletion it did not make, and a reply that lists slots without `old` still clears them.
    let retired = !names.old_slots.is_empty();
    match (names.original, names.staging, retired) {
        (false, true, true) => vec![RecoveryStep::Promote, RecoveryStep::DeleteOld],
        (false, true, false) => vec![RecoveryStep::Promote],
        (true, true, true) => vec![RecoveryStep::RemoveStaging, RecoveryStep::DeleteOld],
        (true, true, false) => vec![RecoveryStep::RemoveStaging],
        (_, false, true) => vec![RecoveryStep::DeleteOld],
        (_, false, false) => Vec::new(),
    }
}

pub fn old_slots_of(reply: &HelperReply) -> Vec<OldSlot> {
    match reply.present.as_ref() {
        Some(present) => match &present.old_slots {
            Some(slots) => slots.clone(),
            None if present.old => vec![OldSlot::ZERO],
            None => Vec::new(),
        },
        None => Vec::new(),
    }
}

pub fn names_from_read(reply: &HelperReply) -> MigrationNames {
    MigrationNames {
        original: reply.owned == Some(false)
            || (reply.owned == Some(true) && reply.recover != Some(true)),
        staging: reply
            .present
            .as_ref()
            .is_some_and(|present| present.staging),
        old: reply.present.as_ref().is_some_and(|present| present.old),
        old_slots: old_slots_of(reply),
    }
}

fn call(verb: HelperVerb, account: String) -> HelperCall {
    HelperCall {
        verb,
        account,
        value: None,
        store: None,
    }
}

pub async fn delete_old<H, HF, D, DF, E>(
    name: &str,
    helper: &mut H,
    delete_own: &mut D,
) -> Result<bool, HelperError>
where
    H: FnMut(HelperCall) -> HF,
    HF: Future<Output = Result<HelperReply, HelperError>>,
    D: FnMut(String) -> DF,
    DF: Future<Output = Result<bool, E>>,
{
    // The alternate deletion runs only where this process is known to hold the lock: the request never reached a
    // helper that could take it, or the helper gave the lock back before answering. Every other failure leaves lock
    // ownership unproven (a lease that was never held, a task dropped between handover and restore), so the copy stays
    // and the failure reaches the caller.
    match helper(call(HelperVerb::Remove, name.to_owned())).await {
        Ok(reply) if reply.ok == Some(true) => return Ok(true),
        Ok(_) => {}
        Err(
            HelperError::Spawn(_)
            | HelperError::MissingPid
            | HelperError::MissingPipe(_)
            | HelperError::Encode(_)
            | HelperError::Io(_)
            | HelperError::NoReply
            | HelperError::InvalidJson
            | HelperError::UnexpectedReply,
        ) => {}
        Err(error) => return Err(error),
    }
    Ok(delete_own(name.to_owned()).await.unwrap_or(false))
}

pub async fn delete_old_slots<H, HF, D, DF, E>(
    account: &str,
    slots: &[OldSlot],
    helper: &mut H,
    delete_own: &mut D,
) -> Result<bool, HelperError>
where
    H: FnMut(HelperCall) -> HF,
    HF: Future<Output = Result<HelperReply, HelperError>>,
    D: FnMut(String) -> DF,
    DF: Future<Output = Result<bool, E>>,
{
    let mut cleared = true;
    for slot in slots {
        if !delete_old(&old_slot_name(account, *slot), helper, delete_own).await? {
            cleared = false;
        }
    }
    Ok(cleared)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryOutcome {
    pub applied: Vec<RecoveryStep>,
    pub failed: Option<RecoveryStep>,
}

pub async fn run_recovery<H, HF, D, DF, E>(
    account: &str,
    names: &MigrationNames,
    helper: &mut H,
    delete_own_old: &mut D,
) -> Result<RecoveryOutcome, HelperError>
where
    H: FnMut(HelperCall) -> HF,
    HF: Future<Output = Result<HelperReply, HelperError>>,
    D: FnMut(String) -> DF,
    DF: Future<Output = Result<bool, E>>,
{
    let mut applied = Vec::new();
    for step in recovery_plan(names) {
        let ok = match step {
            RecoveryStep::Promote => {
                helper(call(HelperVerb::Promote, account.to_owned()))
                    .await?
                    .ok
                    == Some(true)
            }
            RecoveryStep::RemoveStaging => {
                helper(call(HelperVerb::Remove, format!("{account}.staging")))
                    .await?
                    .ok
                    == Some(true)
            }
            RecoveryStep::DeleteOld => {
                delete_old_slots(account, &names.old_slots, helper, delete_own_old).await?
            }
        };
        if !ok && step != RecoveryStep::DeleteOld {
            return Ok(RecoveryOutcome {
                applied,
                failed: Some(step),
            });
        }
        if ok {
            applied.push(step);
        }
    }
    Ok(RecoveryOutcome {
        applied,
        failed: None,
    })
}
