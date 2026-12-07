//! Upstream: packages/memory-core/src/sync/engine/held.ts and failure.ts (omo v5.1.101).

use std::collections::{BTreeMap, BTreeSet};

use super::batches::plan_batches;
use super::engine_deps::EngineDeps;
use super::error::EngineResult;
use super::journal::{HeldItems, SyncJournal};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OversizedItemFailure {
    pub keys: Vec<String>,
    pub stuck: Vec<String>,
    pub limit_bytes: usize,
    pub reason: String,
    pub action: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldShown {
    pub failure: OversizedItemFailure,
    pub since: i64,
    pub attempts: u64,
}

fn name_keys(keys: &[String]) -> String {
    if keys.len() <= 3 {
        keys.join(", ")
    } else {
        format!("{} and {} more", keys[..3].join(", "), keys.len() - 3)
    }
}

pub fn held_shown(held: &HeldItems, limit_bytes: usize) -> HeldShown {
    let mib = 1024 * 1024;
    let limit = if limit_bytes % mib == 0 {
        format!("{} MiB", limit_bytes / mib)
    } else {
        format!("{limit_bytes} bytes")
    };
    let fixable: Vec<String> = held
        .keys
        .iter()
        .filter(|key| !held.stuck.contains(key))
        .cloned()
        .collect();
    let reason = if fixable.is_empty() {
        let files = if held.keys.len() == 1 {
            "one memory file".to_string()
        } else {
            format!("{} memory files", held.keys.len())
        };
        format!(
            "A change queued on this device for {files} cannot be sent from it. Every other memory keeps syncing."
        )
    } else if held.keys.len() == 1 {
        format!(
            "A change to one memory file is larger than the {limit} sync limit, so that file is not synced. Every other memory keeps syncing."
        )
    } else {
        format!(
            "Changes to {} memory files are larger than the {limit} sync limit, so those files are not synced. Every other memory keeps syncing.",
            held.keys.len()
        )
    };
    let mut actions = Vec::new();
    if !fixable.is_empty() {
        let ending = if fixable.len() == 1 {
            "it syncs"
        } else {
            "each syncs"
        };
        actions.push(format!(
            "Shrink or split {} to stay under {limit}; {ending} on its own once it fits.",
            name_keys(&fixable)
        ));
    }
    if !held.stuck.is_empty() {
        actions.push(format!(
            "{} cannot be sent from this device even if made smaller; the change stays on this device, and with OMO_DEBUG=1 the memory log has the detail.",
            name_keys(&held.stuck)
        ));
    }
    HeldShown {
        failure: OversizedItemFailure {
            keys: held.keys.clone(),
            stuck: held.stuck.clone(),
            limit_bytes,
            reason,
            action: actions.join(" "),
        },
        since: held.since,
        attempts: held.cycles,
    }
}

pub struct CycleEnd<'a> {
    pub captured: &'a BTreeMap<String, String>,
    pub refused: u64,
    pub offline: Option<u64>,
    pub memories: usize,
}

fn same_hold(a: Option<&HeldItems>, b: Option<&HeldItems>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => a.keys == b.keys && a.stuck == b.stuck && a.prints == b.prints,
        (None, Some(_)) | (Some(_), None) => false,
    }
}

pub fn record_held(
    deps: &EngineDeps,
    journal: &SyncJournal,
    end: CycleEnd<'_>,
) -> EngineResult<Vec<String>> {
    let limit = deps
        .batch_bytes
        .unwrap_or_else(|| deps.sealer.limit_bytes());
    let pending = journal.pending()?;
    let plan = plan_batches(&pending.items, limit, &BTreeSet::new(), |key, bytes| {
        deps.sealer.record_bytes(key, bytes)
    });
    let stuck: Vec<String> = plan
        .held
        .iter()
        .map(|item| item.key.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let keys: Vec<String> = end
        .captured
        .keys()
        .cloned()
        .chain(stuck.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let previous = journal.state()?.held;
    let next = if keys.is_empty() {
        None
    } else {
        Some(HeldItems {
            keys: keys.clone(),
            stuck,
            since: previous
                .as_ref()
                .map_or_else(|| deps.clock.now(), |held| held.since),
            cycles: previous
                .as_ref()
                .map_or(1, |held| held.cycles.saturating_add(1)),
            prints: end.captured.clone(),
        })
    };
    if end.refused == 0
        || (end.refused > 0 && next.is_some())
        || !same_hold(previous.as_ref(), next.as_ref())
    {
        journal.update_state(|state| {
            state.held = next;
            if end.refused == 0 {
                state.last_synced_at = Some(deps.clock.now());
                if let Some(count) = end.offline {
                    state.updated_while_offline = Some(count);
                } else if end.memories > 0 {
                    state.updated_while_offline = None;
                }
            }
        })?;
    }
    Ok(keys)
}

#[cfg(test)]
#[path = "held_tests.rs"]
mod tests;
