use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use account_core::calls::custody_lock::{
    DEFAULT_WAIT, FOREIGN_SCOPE_BREAK_AGE_MS, HOLDERLESS_BREAK_AGE_MS, LockClock, LockWait,
    custody_lock_path, with_custody_lock, with_custody_lock_at,
};
use account_core::calls::process_scope::{process_scope, process_start};
use serde_json::{Value, json};

const DEAD_PID: u32 = 2_147_483_647;

struct TestClock {
    now: Cell<i64>,
    step: i64,
    on_pause: RefCell<Box<dyn FnMut()>>,
}

impl TestClock {
    fn at(now: i64) -> Self {
        Self {
            now: Cell::new(now),
            step: 0,
            on_pause: RefCell::new(Box::new(|| {})),
        }
    }

    fn stepping(now: i64, step: i64) -> Self {
        Self {
            now: Cell::new(now),
            step,
            on_pause: RefCell::new(Box::new(|| {})),
        }
    }

    fn on_pause(mut self, action: impl FnMut() + 'static) -> Self {
        self.on_pause = RefCell::new(Box::new(action));
        self
    }
}

impl LockClock for TestClock {
    fn now_ms(&self) -> i64 {
        self.now.get()
    }

    fn pause(&self, _millis: u64) {
        self.now.set(self.now.get() + self.step);
        (self.on_pause.borrow_mut())();
    }
}

struct Fixture {
    _directory: tempfile::TempDir,
    log: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("temp dir");
        let log = directory.path().join("custody.jsonl");
        Self {
            _directory: directory,
            log,
        }
    }

    fn lock(&self) -> PathBuf {
        custody_lock_path(&self.log)
    }

    fn break_lock(&self) -> PathBuf {
        let mut text = self.lock().as_os_str().to_owned();
        text.push(".break");
        PathBuf::from(text)
    }

    fn write(&self, path: &Path, text: &str) {
        std::fs::write(path, text).expect("seed");
    }

    fn self_holder(&self) -> Value {
        json!({
            "pid": std::process::id(),
            "start": process_start(std::process::id()),
            "scope": process_scope(),
        })
    }

    fn modified_ms(&self, path: &Path) -> i64 {
        let modified = std::fs::metadata(path)
            .expect("metadata")
            .modified()
            .expect("mtime");
        let elapsed = modified
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after epoch");
        i64::try_from(elapsed.as_millis()).expect("fits")
    }

    fn held(&self, wait: LockWait, clock: &dyn LockClock) -> Option<&'static str> {
        with_custody_lock_at(&self.log, || "held", wait, clock).expect("no io error")
    }
}

const ONE_SHOT: LockWait = LockWait {
    patience_ms: 0,
    cap_ms: 0,
};

#[test]
fn a_live_holder_in_this_scope_is_never_broken_however_old_its_lock() {
    let fixture = Fixture::new();
    fixture.write(&fixture.lock(), &fixture.self_holder().to_string());
    let before = std::fs::read_to_string(fixture.lock()).expect("lock");
    let future = fixture.modified_ms(&fixture.lock()) + FOREIGN_SCOPE_BREAK_AGE_MS * 2;
    assert_eq!(fixture.held(ONE_SHOT, &TestClock::at(future)), None);
    assert_eq!(
        std::fs::read_to_string(fixture.lock()).expect("lock"),
        before
    );
}

#[test]
fn a_holder_whose_pid_is_gone_in_this_scope_is_broken_at_once() {
    let fixture = Fixture::new();
    let holder = json!({"pid": DEAD_PID, "start": null, "scope": process_scope()});
    fixture.write(&fixture.lock(), &holder.to_string());
    assert_eq!(fixture.held(ONE_SHOT, &TestClock::at(0)), Some("held"));
    assert!(!fixture.lock().exists());
}

#[test]
fn a_pid_that_now_names_a_process_started_elsewhere_is_broken() {
    let fixture = Fixture::new();
    let holder = json!({
        "pid": std::process::id(),
        "start": "an-earlier-start",
        "scope": process_scope(),
    });
    fixture.write(&fixture.lock(), &holder.to_string());
    assert_eq!(fixture.held(ONE_SHOT, &TestClock::at(0)), Some("held"));
}

#[test]
fn a_foreign_or_unreadable_scope_survives_the_holderless_age_and_breaks_past_its_own() {
    for scope in [json!("another-scope"), json!(null)] {
        let fixture = Fixture::new();
        let holder = json!({"pid": DEAD_PID, "start": null, "scope": scope});
        fixture.write(&fixture.lock(), &holder.to_string());
        let modified = fixture.modified_ms(&fixture.lock());
        assert_eq!(
            fixture.held(
                ONE_SHOT,
                &TestClock::at(modified + HOLDERLESS_BREAK_AGE_MS + 1_000)
            ),
            None
        );
        assert!(fixture.lock().exists());
        assert_eq!(
            fixture.held(
                ONE_SHOT,
                &TestClock::at(modified + FOREIGN_SCOPE_BREAK_AGE_MS + 1_000)
            ),
            Some("held")
        );
    }
}

#[test]
fn a_lock_naming_no_holder_breaks_past_the_holderless_age_only() {
    let fixture = Fixture::new();
    fixture.write(&fixture.lock(), "");
    let modified = fixture.modified_ms(&fixture.lock());
    assert_eq!(
        fixture.held(
            ONE_SHOT,
            &TestClock::at(modified + HOLDERLESS_BREAK_AGE_MS - 1_000)
        ),
        None
    );
    assert!(fixture.lock().exists());
    assert_eq!(
        fixture.held(
            ONE_SHOT,
            &TestClock::at(modified + HOLDERLESS_BREAK_AGE_MS + 1_000)
        ),
        Some("held")
    );
}

#[test]
fn a_dead_break_holder_is_cleared_and_the_lock_is_taken() {
    let fixture = Fixture::new();
    let dead = json!({"pid": DEAD_PID, "start": null, "scope": process_scope()});
    fixture.write(&fixture.lock(), &dead.to_string());
    fixture.write(&fixture.break_lock(), &dead.to_string());
    let clock = TestClock::stepping(fixture.modified_ms(&fixture.lock()), 100);
    let wait = LockWait {
        patience_ms: 500,
        cap_ms: 5_000,
    };
    assert_eq!(fixture.held(wait, &clock), Some("held"));
    assert!(!fixture.lock().exists());
    assert!(!fixture.break_lock().exists());
    let strays: Vec<_> = std::fs::read_dir(fixture.log.parent().expect("parent"))
        .expect("dir")
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".tomb") || name.contains(".taking"))
        .collect();
    assert_eq!(strays, Vec::<String>::new());
}

#[test]
fn a_live_breaker_keeps_its_claim_and_no_other_waiter_breaks_the_lock() {
    let fixture = Fixture::new();
    let dead = json!({"pid": DEAD_PID, "start": null, "scope": process_scope()});
    fixture.write(&fixture.lock(), &dead.to_string());
    fixture.write(&fixture.break_lock(), &fixture.self_holder().to_string());
    let clock = TestClock::stepping(fixture.modified_ms(&fixture.lock()), 100);
    let wait = LockWait {
        patience_ms: 200,
        cap_ms: 1_000,
    };
    assert_eq!(fixture.held(wait, &clock), None);
    assert!(fixture.lock().exists());
    assert!(fixture.break_lock().exists());
}

#[test]
fn a_moving_holder_is_not_starved_and_the_waiter_takes_the_lock() {
    let fixture = Fixture::new();
    fixture.write(&fixture.lock(), &fixture.self_holder().to_string());
    let path = fixture.lock();
    let holder = fixture.self_holder().to_string();
    let turns = Cell::new(0);
    let clock = TestClock::stepping(fixture.modified_ms(&path), 100).on_pause(move || {
        let turn = turns.get() + 1;
        turns.set(turn);
        if turn < 5 {
            let mut value: Value = serde_json::from_str(&holder).expect("holder");
            value["turn"] = json!(turn);
            std::fs::write(&path, value.to_string()).expect("move");
        } else {
            std::fs::remove_file(&path).expect("release");
        }
    });
    let wait = LockWait {
        patience_ms: 200,
        cap_ms: 2_000,
    };
    assert_eq!(fixture.held(wait, &clock), Some("held"));
}

#[test]
fn the_cap_ends_the_wait_while_the_holder_stays() {
    let fixture = Fixture::new();
    fixture.write(&fixture.lock(), &fixture.self_holder().to_string());
    let clock = TestClock::stepping(fixture.modified_ms(&fixture.lock()), 100);
    let wait = LockWait {
        patience_ms: 300,
        cap_ms: 600,
    };
    assert_eq!(fixture.held(wait, &clock), None);
    assert!(fixture.lock().exists());
}

#[test]
fn the_taken_lock_names_the_taker_before_the_action_runs() {
    let fixture = Fixture::new();
    let taken = with_custody_lock(
        &fixture.log,
        || std::fs::read_to_string(fixture.lock()).expect("held lock"),
        DEFAULT_WAIT,
    )
    .expect("no io error")
    .expect("acquired");
    let value: Value = serde_json::from_str(&taken).expect("holder");
    assert_eq!(value["pid"], json!(std::process::id()));
    assert_eq!(value["scope"].as_str().map(str::to_owned), process_scope());
    assert_eq!(
        value["start"].as_str().map(str::to_owned),
        process_start(std::process::id())
    );
    let acquisition = value["acquisition"].as_str().expect("acquisition");
    assert_eq!(acquisition.len(), 36);
    assert!(!fixture.lock().exists());
}

#[test]
fn concurrent_waiters_recover_a_dead_holder_and_never_hold_the_lock_together() {
    let fixture = Fixture::new();
    let holders = 8;
    let inside = Arc::new(AtomicUsize::new(0));
    let most = Arc::new(AtomicUsize::new(0));
    let dead = json!({"pid": DEAD_PID, "start": null, "scope": process_scope()});
    fixture.write(&fixture.lock(), &dead.to_string());
    let threads: Vec<_> = (0..holders)
        .map(|_| {
            let log = fixture.log.clone();
            let inside = Arc::clone(&inside);
            let most = Arc::clone(&most);
            std::thread::spawn(move || {
                let taken = with_custody_lock(
                    &log,
                    || {
                        let current = inside.fetch_add(1, Ordering::SeqCst) + 1;
                        most.fetch_max(current, Ordering::SeqCst);
                        std::thread::yield_now();
                        inside.fetch_sub(1, Ordering::SeqCst);
                    },
                    DEFAULT_WAIT,
                )
                .expect("no io error");
                taken.is_some()
            })
        })
        .collect();
    let acquired = threads
        .into_iter()
        .filter(|thread| thread.join().expect("thread"))
        .count();
    assert_eq!(acquired, holders);
    assert_eq!(most.load(Ordering::SeqCst), 1);
    assert!(!fixture.lock().exists());
}
