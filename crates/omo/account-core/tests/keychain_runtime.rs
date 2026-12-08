//! The ported cases of `runtime-capabilities.test.ts`, `approval-cache.test.ts` and
//! `signature.test.ts`: what a built runtime declares about itself, the one cached approval of this
//! process, and one signature verdict per unchanged file identity.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use account_core::keychain_helper::approval_cache::{
    ApprovalAnswer, ApprovalClock, ApprovalEntry, ItemAttributes, create_approval_cache_with,
    is_entry_valid,
};
use account_core::keychain_helper::runtime_capabilities::{
    declares_keychain_handoff, runtime_capabilities_text,
};
use account_core::keychain_helper::signature::{SignatureChecker, SignatureVerdict};

const ACCOUNT: &str = "account";

/// A clock a test moves by hand; every clone is the same clock.
#[derive(Clone)]
struct FakeClock {
    now_ms: Arc<Mutex<u64>>,
    slept: Arc<AtomicUsize>,
}

impl FakeClock {
    fn new(now_seconds: f64) -> Self {
        Self {
            now_ms: Arc::new(Mutex::new((now_seconds * 1_000.0) as u64)),
            slept: Arc::new(AtomicUsize::new(0)),
        }
    }

    fn slept(&self) -> usize {
        self.slept.load(Ordering::SeqCst)
    }
}

impl ApprovalClock for FakeClock {
    fn now_seconds(&self) -> f64 {
        let now = *self
            .now_ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        now as f64 / 1_000.0
    }

    fn sleep_ms(&self, ms: u64) {
        self.slept.fetch_add(1, Ordering::SeqCst);
        let mut now = self
            .now_ms
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *now += ms;
    }
}

fn approved(value: &str, cdat: f64, mdat: f64) -> ApprovalAnswer {
    ApprovalAnswer::Approved {
        value: value.to_string(),
        attributes: ItemAttributes { cdat, mdat },
    }
}

fn entry() -> ApprovalEntry {
    ApprovalEntry {
        item: ACCOUNT.to_string(),
        value: "v".to_string(),
        cdat: 100.0,
        mdat: 200.0,
        read_started_at: 300.5,
    }
}

fn attributes(cdat: f64, mdat: f64) -> ItemAttributes {
    ItemAttributes { cdat, mdat }
}

#[test]
fn a_runtime_declaring_handoff_at_level_one_or_above_supports_it() {
    assert_eq!(
        runtime_capabilities_text(),
        "{\"keychainHandoff\":1}\n".to_string()
    );
    assert!(declares_keychain_handoff(&runtime_capabilities_text()));
    assert!(declares_keychain_handoff("{\"keychainHandoff\":2}"));
    assert!(!declares_keychain_handoff("{\"keychainHandoff\":0}"));
    assert!(!declares_keychain_handoff("{}"));
    assert!(!declares_keychain_handoff("not json"));
    assert!(!declares_keychain_handoff("{\"keychainHandoff\":1.5}"));
    assert!(!declares_keychain_handoff("{\"keychainHandoff\":\"1\"}"));
}

#[test]
fn an_unchanged_item_stays_valid_and_every_kind_of_change_drops_it() {
    assert!(is_entry_valid(&entry(), &attributes(100.0, 200.0), 301.0));
    assert!(!is_entry_valid(&entry(), &attributes(100.0, 301.0), 302.0));
    assert!(!is_entry_valid(&entry(), &attributes(150.0, 200.0), 302.0));
    assert!(!is_entry_valid(&entry(), &attributes(100.0, 300.0), 302.0));
    assert!(!is_entry_valid(&entry(), &attributes(100.0, 200.0), 299.0));
}

#[test]
fn concurrent_callers_never_open_a_second_dialog() {
    let cache = create_approval_cache_with(Box::new(FakeClock::new(1_000.0)));
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let mut handles = Vec::new();
    for _ in 0..4 {
        let cache = cache.clone();
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        handles.push(std::thread::spawn(move || {
            cache
                .approve::<_, String>(ACCOUNT, || {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(approved("token", 10.0, 20.0))
                })
                .expect("an approval is an answer")
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }
    assert_eq!(peak.load(Ordering::SeqCst), 1);
    assert_eq!(
        cache.consume(ACCOUNT, &attributes(10.0, 20.0)),
        Some("token".to_string())
    );
}

#[test]
fn a_cached_answer_never_serves_a_different_item_with_equal_attributes() {
    // Two items created and modified in the same second are indistinguishable by attributes alone, so the cached
    // answer is also bound to the item it was read from. One cache holds them, as the process-wide cache does.
    let cache = create_approval_cache_with(Box::new(FakeClock::new(1_000.0)));
    cache
        .approve::<_, String>(ACCOUNT, || Ok(approved("token", 10.0, 20.0)))
        .expect("an approval is an answer");
    assert_eq!(
        cache.consume(ACCOUNT, &attributes(10.0, 20.0)),
        Some("token".to_string())
    );
    assert_eq!(
        cache.consume("another-account", &attributes(10.0, 20.0)),
        None
    );
    // Reading under the wrong name also drops the entry, so the right name cannot revive it afterwards.
    assert_eq!(cache.consume(ACCOUNT, &attributes(10.0, 20.0)), None);
}

#[test]
fn a_write_stamped_far_in_the_future_drops_the_entry_instead_of_holding_the_lock() {
    let clock = FakeClock::new(1_000.0);
    let cache = create_approval_cache_with(Box::new(clock.clone()));
    cache
        .approve::<_, String>(ACCOUNT, || Ok(approved("old", 10.0, 20.0)))
        .expect("an approval is an answer");
    // Ten seconds ahead is past the ceiling, so the wait ends at once and the entry is dropped.
    cache.after_own_write(ACCOUNT, "refreshed", || Some(attributes(10.0, 1_010.0)));
    assert_eq!(clock.slept(), 0, "the ceiling stopped the wait");
    assert_eq!(cache.consume(ACCOUNT, &attributes(10.0, 1_010.0)), None);
}

#[test]
fn the_same_second_defence_holds_at_real_epoch_magnitudes() {
    // A real reply carries epoch seconds (~1.76e9).
    let cache = create_approval_cache_with(Box::new(FakeClock::new(1_760_000_125.0)));
    cache
        .approve::<_, String>(ACCOUNT, || {
            Ok(approved("token", 1_760_000_000.0, 1_760_000_123.0))
        })
        .expect("an approval is an answer");
    assert_eq!(
        cache.consume(ACCOUNT, &attributes(1_760_000_000.0, 1_760_000_123.0)),
        Some("token".to_string())
    );
    let cache = create_approval_cache_with(Box::new(FakeClock::new(1_760_000_124.5)));
    cache
        .approve::<_, String>(ACCOUNT, || {
            Ok(approved("token", 1_760_000_000.0, 1_760_000_124.0))
        })
        .expect("an approval is an answer");
    // Identical attributes, so only the same-second clause can refuse this read.
    assert_eq!(
        cache.consume(ACCOUNT, &attributes(1_760_000_000.0, 1_760_000_124.0)),
        None
    );
}

#[test]
fn two_items_approving_at_once_each_cache_its_own_answer() {
    // The guard is held across `run`, so the two dialogs never overlap and neither caller can label the cache with
    // its own name over an answer it did not receive.
    let cache = create_approval_cache_with(Box::new(FakeClock::new(1_000.0)));
    let attributes = attributes(10.0, 20.0);
    let active = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let last = Arc::new(Mutex::new(String::new()));
    let mut handles = Vec::new();
    for item in [ACCOUNT, "second-account"] {
        let cache = cache.clone();
        let active = Arc::clone(&active);
        let peak = Arc::clone(&peak);
        let last = Arc::clone(&last);
        handles.push(std::thread::spawn(move || {
            cache
                .approve::<_, String>(item, || {
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    *last.lock().expect("last") = item.to_string();
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(approved(item, 10.0, 20.0))
                })
                .expect("an approval is an answer")
        }));
    }
    for handle in handles {
        let _ = handle.join();
    }
    assert_eq!(peak.load(Ordering::SeqCst), 1, "the dialogs overlapped");
    let winner = last.lock().expect("last").clone();
    assert_eq!(
        cache.consume(&winner, &attributes).as_deref(),
        Some(winner.as_str())
    );
    assert_eq!(
        cache.consume("the-other-one", &attributes),
        None,
        "a name that never approved is not served"
    );
}

#[test]
fn a_denial_is_remembered_for_background_paths_until_an_approval_clears_it() {
    let cache = create_approval_cache_with(Box::new(FakeClock::new(1_000.0)));
    cache
        .approve::<_, String>(ACCOUNT, || Ok(ApprovalAnswer::Denied))
        .expect("a denial is an answer");
    assert!(cache.denied_for_background());
    assert_eq!(cache.consume(ACCOUNT, &attributes(1.0, 1.0)), None);
    cache
        .approve::<_, String>(ACCOUNT, || Ok(approved("ok", 1.0, 2.0)))
        .expect("an approval is an answer");
    assert!(!cache.denied_for_background());
}

#[test]
fn this_process_own_write_keeps_serving_and_a_later_foreign_write_drops_it() {
    let clock = FakeClock::new(1_000.2);
    let cache = create_approval_cache_with(Box::new(clock.clone()));
    cache
        .approve::<_, String>(ACCOUNT, || Ok(approved("old", 10.0, 20.0)))
        .expect("an approval is an answer");
    let written = attributes(10.0, 1_000.0);
    let mut served = written;
    cache.after_own_write(ACCOUNT, "refreshed", || Some(served));
    assert!(clock.slept() > 0);
    assert!(clock.now_seconds().floor() > 1_000.0);
    assert_eq!(
        cache.consume(ACCOUNT, &served),
        Some("refreshed".to_string())
    );
    served = attributes(10.0, clock.now_seconds().floor());
    assert_eq!(cache.consume(ACCOUNT, &served), None);
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("omo-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

static CHECKS: AtomicUsize = AtomicUsize::new(0);

fn counting_check(_path: &str, _requirement: &str) -> bool {
    CHECKS.fetch_add(1, Ordering::SeqCst);
    true
}

fn failing_check(_path: &str, _requirement: &str) -> bool {
    false
}

#[test]
fn one_verdict_per_unchanged_file_identity_is_remembered_and_a_rewrite_is_checked_again() {
    let dir = scratch("sig-identity");
    let file = dir.join("omo-keychain");
    std::fs::write(&file, "signed helper").expect("the file is written");
    CHECKS.store(0, Ordering::SeqCst);
    let checker = SignatureChecker::new(counting_check, "requirement");
    let path = file.to_string_lossy().into_owned();
    assert_eq!(checker.check(&path), SignatureVerdict::Valid);
    assert_eq!(checker.check(&path), SignatureVerdict::Valid);
    assert_eq!(CHECKS.load(Ordering::SeqCst), 1);
    std::fs::write(&file, "signed helper, new build").expect("the file is rewritten");
    assert_eq!(checker.check(&path), SignatureVerdict::Valid);
    assert_eq!(CHECKS.load(Ordering::SeqCst), 2);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_file_answers_missing_and_a_failing_checker_answers_invalid() {
    let checker = SignatureChecker::new(failing_check, "requirement");
    assert_eq!(
        checker.check("/definitely/not/a/helper/copy"),
        SignatureVerdict::Missing
    );
    let dir = scratch("sig-invalid");
    let file = dir.join("omo-keychain");
    std::fs::write(&file, "tampered").expect("the file is written");
    assert_eq!(
        checker.check(&file.to_string_lossy()),
        SignatureVerdict::Invalid
    );
    let _ = std::fs::remove_dir_all(&dir);
}
