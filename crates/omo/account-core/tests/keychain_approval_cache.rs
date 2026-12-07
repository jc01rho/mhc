use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use account_core::keychain_helper::approval_cache::{
    ApprovalAnswer, ApprovalCache, ApprovalClock, ApprovalEntry, ApprovalError, ApprovalResult,
    ClockSleep, ItemAttributes, is_entry_valid,
};
use tokio::sync::oneshot;

struct FakeClock {
    now: Mutex<f64>,
    sleeps: Mutex<Vec<Duration>>,
}

impl FakeClock {
    fn new(now: f64) -> Self {
        Self {
            now: Mutex::new(now),
            sleeps: Mutex::new(Vec::new()),
        }
    }
}

impl ApprovalClock for FakeClock {
    fn now_seconds(&self) -> f64 {
        *self.now.lock().expect("clock")
    }

    fn sleep(&self, duration: Duration) -> ClockSleep<'_> {
        Box::pin(async move {
            self.sleeps.lock().expect("sleeps").push(duration);
            *self.now.lock().expect("clock") += duration.as_secs_f64();
        })
    }
}

/// Every case here uses this one item name; the cross-item case below names a second one.
const ITEM: &str = "account";

fn approved(value: &str, attributes: ItemAttributes) -> ApprovalAnswer {
    ApprovalAnswer::Approved {
        value: value.to_owned(),
        attributes,
    }
}

fn cache_at(now: f64) -> (Arc<ApprovalCache>, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new(now));
    let clock_arg: Arc<dyn ApprovalClock> = clock.clone();
    (Arc::new(ApprovalCache::new(clock_arg)), clock)
}

async fn wait(
    flight: account_core::keychain_helper::approval_cache::ApprovalFlight,
) -> ApprovalAnswer {
    tokio::time::timeout(Duration::from_secs(5), flight.wait())
        .await
        .expect("approval timed out")
        .expect("approval failed")
}

#[test]
fn validity_rejects_changed_items_same_second_writes_and_backwards_clock() {
    let entry = ApprovalEntry {
        item: ITEM.to_owned(),
        value: "token".to_owned(),
        attributes: ItemAttributes {
            cdat: 100.0,
            mdat: 200.0,
        },
        read_started_at: 300.5,
    };
    let cases = [
        (
            ItemAttributes {
                cdat: 100.0,
                mdat: 200.0,
            },
            301.0,
            true,
        ),
        (
            ItemAttributes {
                cdat: 101.0,
                mdat: 200.0,
            },
            301.0,
            false,
        ),
        (
            ItemAttributes {
                cdat: 100.0,
                mdat: 201.0,
            },
            301.0,
            false,
        ),
        (
            ItemAttributes {
                cdat: 100.0,
                mdat: 200.0,
            },
            299.0,
            false,
        ),
    ];
    for (attributes, now, expected) in cases {
        assert_eq!(is_entry_valid(&entry, attributes, now), expected);
    }
    let same_second = ApprovalEntry {
        item: ITEM.to_owned(),
        value: "token".to_owned(),
        attributes: ItemAttributes {
            cdat: 100.0,
            mdat: 300.0,
        },
        read_started_at: 300.5,
    };
    assert!(!is_entry_valid(&same_second, same_second.attributes, 301.0));
}

/// The defence has to hold at the magnitudes a real reply carries, not at the small round numbers above.
#[test]
fn validity_holds_at_epoch_magnitudes() {
    let entry = ApprovalEntry {
        item: ITEM.to_owned(),
        value: "token".to_owned(),
        attributes: ItemAttributes {
            cdat: 1_760_000_000.0,
            mdat: 1_760_000_123.0,
        },
        read_started_at: 1_760_000_124.5,
    };
    assert!(is_entry_valid(&entry, entry.attributes, 1_760_000_125.0));
    let rewritten_in_that_second = ApprovalEntry {
        item: ITEM.to_owned(),
        value: "token".to_owned(),
        attributes: ItemAttributes {
            cdat: 1_760_000_000.0,
            mdat: 1_760_000_124.0,
        },
        read_started_at: 1_760_000_124.5,
    };
    assert!(!is_entry_valid(
        &rewritten_in_that_second,
        rewritten_in_that_second.attributes,
        1_760_000_125.0
    ));
    assert!(!is_entry_valid(&entry, entry.attributes, 1_760_000_123.9));
}

#[tokio::test]
async fn concurrent_callers_share_one_approval_and_its_cached_value() {
    let (cache, _) = cache_at(1_000.0);
    let runs = Arc::new(AtomicUsize::new(0));
    let first_runs = Arc::clone(&runs);
    let second_runs = Arc::clone(&runs);
    let (started_tx, started_rx) = oneshot::channel();
    let (answer_tx, answer_rx) = oneshot::channel();
    let attributes = ItemAttributes {
        cdat: 10.0,
        mdat: 20.0,
    };
    let first = cache.approve(ITEM.to_owned(), move || async move {
        first_runs.fetch_add(1, Ordering::SeqCst);
        started_tx.send(()).expect("started receiver");
        answer_rx.await.expect("answer sender");
        Ok::<_, ApprovalError>(approved("token", attributes))
    });
    let second = cache.approve(ITEM.to_owned(), move || async move {
        second_runs.fetch_add(1, Ordering::SeqCst);
        Ok::<_, ApprovalError>(approved("wrong", attributes))
    });
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .expect("approval did not start")
        .expect("started sender");
    answer_tx.send(()).expect("answer receiver");

    let (first_answer, second_answer) = tokio::join!(wait(first), wait(second));
    assert_eq!(first_answer, approved("token", attributes));
    assert_eq!(second_answer, first_answer);
    assert_eq!(runs.load(Ordering::SeqCst), 1);
    assert_eq!(cache.consume(ITEM, attributes).as_deref(), Some("token"));
}

#[tokio::test]
async fn abandoned_wait_does_not_cancel_a_late_approval() {
    let (cache, _) = cache_at(1_000.0);
    let (started_tx, started_rx) = oneshot::channel();
    let (answer_tx, answer_rx) = oneshot::channel();
    let attributes = ItemAttributes {
        cdat: 10.0,
        mdat: 20.0,
    };
    let abandoned = cache.approve(ITEM.to_owned(), move || async move {
        started_tx.send(()).expect("started receiver");
        answer_rx.await.expect("answer sender");
        Ok::<_, ApprovalError>(approved("late", attributes))
    });
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .expect("approval did not start")
        .expect("started sender");
    drop(abandoned);
    let pending = cache.in_flight().expect("approval remains in flight");
    answer_tx.send(()).expect("answer receiver");

    assert_eq!(wait(pending).await, approved("late", attributes));
    assert_eq!(cache.consume(ITEM, attributes).as_deref(), Some("late"));
    assert!(cache.in_flight().is_none());
}

#[tokio::test]
async fn denial_is_remembered_until_a_later_approval() {
    let (cache, _) = cache_at(1_000.0);
    assert_eq!(
        wait(cache.approve(ITEM.to_owned(), || async { Ok(ApprovalAnswer::Denied) })).await,
        ApprovalAnswer::Denied
    );
    assert!(cache.denied_for_background());
    let attributes = ItemAttributes {
        cdat: 1.0,
        mdat: 2.0,
    };
    assert_eq!(
        wait(cache.approve(ITEM.to_owned(), move || async move {
            Ok(approved("ok", attributes))
        }))
        .await,
        approved("ok", attributes)
    );
    assert!(!cache.denied_for_background());
}

#[tokio::test]
async fn failed_approval_clears_in_flight_so_a_later_caller_can_retry() {
    let (cache, _) = cache_at(1_000.0);
    let failed = cache.approve(ITEM.to_owned(), || async {
        let error: ApprovalError = Arc::new(std::io::Error::other("approval failed"));
        Err(error)
    });
    let result = tokio::time::timeout(Duration::from_secs(5), failed.wait())
        .await
        .expect("approval timed out");
    assert!(result.is_err());
    assert!(cache.in_flight().is_none());
    let attributes = ItemAttributes {
        cdat: 1.0,
        mdat: 2.0,
    };
    assert_eq!(
        wait(cache.approve(ITEM.to_owned(), move || async move {
            Ok(approved("retry", attributes))
        }))
        .await,
        approved("retry", attributes)
    );
}

/// Two items created and modified in the same second are indistinguishable by attributes alone, so the cached answer
/// must also be bound to the item name it was read from.
#[tokio::test]
async fn an_answer_does_not_serve_a_different_item_with_equal_attributes() {
    let (cache, _) = cache_at(1_000.0);
    let attributes = ItemAttributes {
        cdat: 10.0,
        mdat: 20.0,
    };
    wait(cache.approve(ITEM.to_owned(), move || async move {
        Ok(approved("first-item", attributes))
    }))
    .await;
    assert_eq!(
        cache.consume(ITEM, attributes).as_deref(),
        Some("first-item")
    );

    let (cache, _) = cache_at(1_000.0);
    let attributes = ItemAttributes {
        cdat: 10.0,
        mdat: 20.0,
    };
    wait(cache.approve(ITEM.to_owned(), move || async move {
        Ok(approved("first-item", attributes))
    }))
    .await;
    assert_eq!(cache.consume("another-account", attributes), None);
}

#[tokio::test]
async fn missing_attributes_after_own_write_discards_the_cached_value() {
    let (cache, clock) = cache_at(1_000.0);
    let attributes = ItemAttributes {
        cdat: 1.0,
        mdat: 2.0,
    };
    wait(cache.approve(ITEM.to_owned(), move || async move {
        Ok(approved("old", attributes))
    }))
    .await;
    cache
        .after_own_write(ITEM.to_owned(), "new".to_owned(), || async {
            Ok::<_, std::io::Error>(None)
        })
        .await
        .expect("attribute read");
    assert_eq!(cache.consume(ITEM, attributes), None);
    assert!(clock.sleeps.lock().expect("sleeps").is_empty());
}

#[tokio::test]
async fn own_write_is_restamped_after_its_second_and_foreign_write_invalidates_it() {
    let (cache, clock) = cache_at(1_000.2);
    let old = ItemAttributes {
        cdat: 10.0,
        mdat: 20.0,
    };
    wait(cache.approve(
        ITEM.to_owned(),
        move || async move { Ok(approved("old", old)) },
    ))
    .await;
    let written = ItemAttributes {
        cdat: 10.0,
        mdat: 1_000.0,
    };
    cache
        .after_own_write(ITEM.to_owned(), "refreshed".to_owned(), || async {
            Ok::<_, std::io::Error>(Some(written))
        })
        .await
        .expect("restamp");

    let sleeps = clock.sleeps.lock().expect("sleeps").clone();
    assert_eq!(sleeps.len(), 1);
    let slept = sleeps[0].as_millis();
    assert!((700..=900).contains(&slept), "slept {slept}ms");
    assert!(clock.now_seconds() >= 1_001.0);
    assert_eq!(cache.consume(ITEM, written).as_deref(), Some("refreshed"));
    let foreign = ItemAttributes {
        cdat: 10.0,
        mdat: 1_001.0,
    };
    assert_eq!(cache.consume(ITEM, foreign), None);
    assert_eq!(cache.consume(ITEM, written), None);
}

/// The approval task lives in the runtime that started it; a runtime dropped mid-approval takes that task with it.
/// The process-level cache must then answer later callers instead of handing them a flight nobody can complete.
#[tokio::test]
async fn an_approval_lost_with_its_runtime_is_replaced_by_the_next_caller() {
    let (cache, _) = cache_at(1_000.0);
    let (started_tx, started_rx) = oneshot::channel();
    let abandoned = Arc::clone(&cache);
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("thread runtime");
        {
            let _entered = runtime.enter();
            let _flight = abandoned.approve(ITEM.to_owned(), || async {
                std::future::pending::<ApprovalResult>().await
            });
            started_tx.send(()).expect("started receiver");
        }
        drop(runtime);
    })
    .join()
    .expect("thread runtime");
    tokio::time::timeout(Duration::from_secs(5), started_rx)
        .await
        .expect("approval did not start")
        .expect("started sender");

    assert!(cache.in_flight().is_none());
    let attributes = ItemAttributes {
        cdat: 1.0,
        mdat: 2.0,
    };
    assert_eq!(
        wait(cache.approve(ITEM.to_owned(), move || async move {
            Ok(approved("retry", attributes))
        }))
        .await,
        approved("retry", attributes)
    );
}
