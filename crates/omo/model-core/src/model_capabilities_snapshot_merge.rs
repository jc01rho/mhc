use indexmap::IndexMap;

use crate::model_capabilities::ModelCapabilitiesSnapshot;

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
