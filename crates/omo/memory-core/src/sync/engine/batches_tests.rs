use super::*;

// Upstream: packages/memory-core/src/sync/engine/engine-push-shape.test.ts.
fn item(key: &str, ops_len: usize) -> WireItem {
    WireItem {
        key: key.into(),
        ops: "A".repeat(ops_len),
    }
}

#[test]
fn splits_in_capture_order_at_the_limit() -> Result<(), OversizedItemError> {
    // 8 base64 chars = 6 plaintext bytes; limit 10 fits one per batch, 4 chars (3 bytes) pack.
    let items = [item("a", 8), item("b", 4), item("c", 4), item("d", 8)];
    let batches = split_batches(&items, 10)?;
    let keys: Vec<Vec<String>> = batches
        .iter()
        .map(|b| b.iter().map(|i| i.key.clone()).collect())
        .collect();
    let expected: Vec<Vec<String>> =
        vec![vec!["a".into(), "b".into()], vec!["c".into(), "d".into()]];
    assert_eq!(keys, expected);
    Ok(())
}

#[test]
fn an_item_over_the_bound_is_refused_with_its_size() {
    let error = split_batches(&[item("big", 40)], 10).err();
    assert_eq!(
        error.map(|e| e.to_string()),
        Some("item big (30 bytes) exceeds the 10-byte batch bound".to_string())
    );
}

#[test]
fn no_items_make_no_batches() -> Result<(), OversizedItemError> {
    assert!(split_batches(&[], MAX_BATCH_BYTES)?.is_empty());
    Ok(())
}

#[test]
fn padded_base64_counts_only_decoded_operation_bytes() -> Result<(), OversizedItemError> {
    let items = [
        WireItem {
            key: "a".into(),
            ops: "YQ==".into(),
        },
        WireItem {
            key: "b".into(),
            ops: "YWI=".into(),
        },
    ];
    assert_eq!(split_batches(&items, 3)?, vec![items.to_vec()]);
    Ok(())
}

#[test]
fn record_budget_counts_utf8_keys_and_splits_at_the_boundary() -> Result<(), OversizedItemError> {
    let items = [
        WireItem {
            key: "a".into(),
            ops: "YQ==".into(),
        },
        WireItem {
            key: "\u{d55c}".into(),
            ops: "YWI=".into(),
        },
    ];
    let cost = |key: &str, bytes: usize| 2 + key.len() + bytes;
    assert_eq!(
        split_batches_with_budget(&items, 10, cost)?,
        vec![vec![items[0].clone()], vec![items[1].clone()]]
    );
    assert_eq!(
        split_batches_with_budget(&items, 11, cost)?,
        vec![items.to_vec()]
    );
    Ok(())
}

#[test]
fn record_budget_splits_instead_of_overflowing() -> Result<(), OversizedItemError> {
    let items = [item("a", 4), item("b", 4)];
    assert_eq!(
        split_batches_with_budget(&items, usize::MAX, |_, _| usize::MAX)?,
        vec![vec![items[0].clone()], vec![items[1].clone()]]
    );
    Ok(())
}

#[test]
fn oversized_or_withheld_keys_do_not_block_other_items() {
    let items = [
        item("large", 40),
        item("other", 4),
        item("large", 4),
        item("withheld", 4),
    ];
    let withheld = BTreeSet::from(["withheld".to_string()]);
    let plan = plan_batches(&items, 6, &withheld, |_, bytes| bytes);
    assert_eq!(plan.batches, vec![vec![items[1].clone()]]);
    assert_eq!(
        plan.held,
        vec![items[0].clone(), items[2].clone(), items[3].clone()]
    );
}
