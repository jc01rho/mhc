//! Upstream: packages/memory-core/src/sync/engine/batches.ts (omo v5.1.101).

use std::collections::BTreeSet;

use super::journal::WireItem;

/// sync-design §6: at most 8 MiB of plaintext per batch, a hard bound.
pub const MAX_BATCH_BYTES: usize = 8 * 1024 * 1024;

fn plaintext_bytes(item: &WireItem) -> usize {
    let encoded = item.ops.as_bytes();
    let padding = encoded
        .iter()
        .rev()
        .take_while(|&&byte| byte == b'=')
        .count()
        .min(2);
    (encoded.len() / 4 * 3 + encoded.len() % 4 * 3 / 4).saturating_sub(padding)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OversizedItemError(pub String);

impl std::fmt::Display for OversizedItemError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for OversizedItemError {}

/// Splits pending items between items, in capture order, so no batch exceeds `limit` plaintext
/// bytes. An item that alone exceeds the bound is refused here; the item store must slice it by
/// version range before it reaches the push path.
pub fn split_batches(
    items: &[WireItem],
    limit: usize,
) -> Result<Vec<Vec<WireItem>>, OversizedItemError> {
    split_batches_with_budget(items, limit, |_, bytes| bytes)
}

/// Splits using the sealer's full record cost rather than the operation body alone.
pub fn split_batches_with_budget(
    items: &[WireItem],
    limit: usize,
    cost: impl Fn(&str, usize) -> usize,
) -> Result<Vec<Vec<WireItem>>, OversizedItemError> {
    let mut batches = Vec::new();
    let mut current: Vec<WireItem> = Vec::new();
    let mut size = 0usize;
    for item in items {
        let bytes = cost(&item.key, plaintext_bytes(item));
        if bytes > limit {
            return Err(OversizedItemError(format!(
                "item {} ({bytes} bytes) exceeds the {limit}-byte batch bound",
                item.key
            )));
        }
        if !current.is_empty() && bytes > limit.saturating_sub(size) {
            batches.push(std::mem::take(&mut current));
            size = 0;
        }
        current.push(item.clone());
        size += bytes;
    }
    if !current.is_empty() {
        batches.push(current);
    }
    Ok(batches)
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PushPlan {
    pub batches: Vec<Vec<WireItem>>,
    pub held: Vec<WireItem>,
}

pub fn plan_batches(
    items: &[WireItem],
    limit: usize,
    withheld: &BTreeSet<String>,
    cost: impl Fn(&str, usize) -> usize,
) -> PushPlan {
    let mut plan = PushPlan::default();
    let mut held_keys = withheld.clone();
    let mut current = Vec::new();
    let mut size = 0usize;
    for item in items {
        let bytes = cost(&item.key, plaintext_bytes(item));
        if held_keys.contains(&item.key) || bytes > limit {
            held_keys.insert(item.key.clone());
            plan.held.push(item.clone());
            continue;
        }
        if !current.is_empty() && bytes > limit.saturating_sub(size) {
            plan.batches.push(std::mem::take(&mut current));
            size = 0;
        }
        current.push(item.clone());
        size += bytes;
    }
    if !current.is_empty() {
        plan.batches.push(current);
    }
    plan
}

#[cfg(test)]
#[path = "batches_tests.rs"]
mod tests;
