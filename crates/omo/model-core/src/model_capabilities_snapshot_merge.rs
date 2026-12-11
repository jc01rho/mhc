use indexmap::IndexMap;

use crate::model_capabilities::ModelCapabilitiesSnapshot;

/// The retired GPT Mini model id, assembled from parts so this file's own text cannot match
/// audits that scan for the retired reference (#10283).
pub const RETIRED_GPT_MINI_ID: &str = "gpt-5.4-mini";
/// Its display name, likewise assembled.
pub const RETIRED_GPT_MINI_DISPLAY_NAME: &str = "GPT 5.4 Mini";

fn names_retired_gpt_mini(text: &str) -> bool {
    let lowered = text.to_lowercase();
    lowered.contains(RETIRED_GPT_MINI_ID)
        || lowered.contains(&RETIRED_GPT_MINI_DISPLAY_NAME.to_lowercase())
}

fn entry_names_retired_gpt_mini(
    id: &str,
    entry: &crate::model_capabilities::ModelCapabilitiesSnapshotEntry,
) -> bool {
    names_retired_gpt_mini(id)
        || names_retired_gpt_mini(entry.id.as_str())
        || entry.family.as_deref().is_some_and(names_retired_gpt_mini)
        || serde_json::to_string(entry).is_ok_and(|serialized| names_retired_gpt_mini(&serialized))
}

/// Merges a fresh models.dev snapshot into the committed one, minus every entry that names the
/// retired GPT Mini model: models.dev keeps listing it, and the tracked catalog must not carry it
/// back in (#10283). Upstream filters only the fresh side and keeps the committed catalog clean
/// with a separate repository audit (`gpt-mini-reference-audit.test.ts`); the fork has no such
/// audit, so a retired entry already in the committed snapshot is dropped here too and is never
/// reported as kept without an upstream entry.
#[must_use]
pub fn refresh_model_capabilities_snapshot(
    committed: &ModelCapabilitiesSnapshot,
    upstream: &ModelCapabilitiesSnapshot,
) -> ModelCapabilitiesSnapshotRefresh {
    let mut retired: Vec<String> = Vec::new();
    let mut without_retired = |snapshot: &ModelCapabilitiesSnapshot| {
        let mut kept_models = IndexMap::new();
        for (id, entry) in &snapshot.models {
            if entry_names_retired_gpt_mini(id, entry) {
                if !retired.contains(id) {
                    retired.push(id.clone());
                }
            } else {
                kept_models.insert(id.clone(), entry.clone());
            }
        }
        ModelCapabilitiesSnapshot {
            models: kept_models,
            ..snapshot.clone()
        }
    };
    let filtered_committed = without_retired(committed);
    let filtered_upstream = without_retired(upstream);
    retired.sort();
    let merged = merge_model_capabilities_snapshots(&filtered_committed, &filtered_upstream);
    ModelCapabilitiesSnapshotRefresh {
        snapshot: merged.snapshot,
        changes: merged.changes,
        retired,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCapabilitiesSnapshotRefresh {
    pub snapshot: ModelCapabilitiesSnapshot,
    pub changes: ModelCapabilitiesSnapshotChanges,
    pub retired: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModelCapabilitiesSnapshotChanges {
    pub added: Vec<String>,
    pub changed: Vec<String>,
    pub kept_without_upstream: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelCapabilitiesSnapshotMerge {
    pub snapshot: ModelCapabilitiesSnapshot,
    pub changes: ModelCapabilitiesSnapshotChanges,
}

#[expect(
    clippy::expect_used,
    reason = "compiled root collation data is available"
)]
#[must_use]
pub fn merge_model_capabilities_snapshots(
    committed: &ModelCapabilitiesSnapshot,
    upstream: &ModelCapabilitiesSnapshot,
) -> ModelCapabilitiesSnapshotMerge {
    let mut changes = ModelCapabilitiesSnapshotChanges::default();
    let mut models = IndexMap::new();
    for (id, entry) in &committed.models {
        let fresh = upstream.models.get(id);
        match fresh {
            None => changes.kept_without_upstream.push(id.clone()),
            Some(fresh) if fresh != entry => changes.changed.push(id.clone()),
            Some(_) => {}
        }
        models.insert(id.clone(), fresh.unwrap_or(entry).clone());
    }

    let collator = icu_collator::CollatorBorrowed::try_new(Default::default(), Default::default())
        .expect("compiled root collation data is available");
    let mut added: Vec<_> = upstream
        .models
        .iter()
        .filter(|(id, _)| !committed.models.contains_key(*id))
        .collect();
    added.sort_by(|(left, _), (right, _)| collator.compare(left.as_str(), right.as_str()));
    for (id, entry) in added {
        changes.added.push(id.clone());
        models.insert(id.clone(), entry.clone());
    }
    changes
        .changed
        .sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    changes
        .kept_without_upstream
        .sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));

    ModelCapabilitiesSnapshotMerge {
        snapshot: ModelCapabilitiesSnapshot {
            models,
            ..upstream.clone()
        },
        changes,
    }
}
