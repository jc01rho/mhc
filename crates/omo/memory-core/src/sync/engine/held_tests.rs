// Upstream: packages/memory-core/src/sync/engine/engine-oversized-item.test.ts.
use std::collections::BTreeMap;

use super::*;

#[test]
fn held_status_retains_keys_stuck_keys_limit_and_cycle_history() {
    let held = HeldItems {
        keys: vec!["a.md".into(), "b.md".into()],
        stuck: vec!["b.md".into()],
        since: 17,
        cycles: 3,
        prints: BTreeMap::new(),
    };
    let shown = held_shown(&held, 128);
    assert_eq!(shown.failure.keys, vec!["a.md", "b.md"]);
    assert_eq!(shown.failure.stuck, vec!["b.md"]);
    assert_eq!(shown.failure.limit_bytes, 128);
    assert_eq!(shown.since, 17);
    assert_eq!(shown.attempts, 3);
}
