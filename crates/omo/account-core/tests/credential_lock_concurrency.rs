use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::Poll;

use account_core::credential_lock::{
    CredentialLockError, CredentialLockWaitOptions, LockClock, LockError, credential_lock_paths_in,
    credential_lock_scope, held_credential_lease_in, with_credential_lock_in,
    with_credential_lock_in_with_clock,
};
use tokio::sync::oneshot;

const API: &str = "https://accounts.example.com";

async fn start_pending<F: Future>(mut future: Pin<&mut F>) {
    poll_fn(|context| match future.as_mut().poll(context) {
        Poll::Pending => Poll::Ready(()),
        Poll::Ready(_) => panic!("operation completed before it was released"),
    })
    .await;
}

#[tokio::test]
async fn independent_waiters_enter_in_fifo_order() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let order = Arc::new(Mutex::new(Vec::new()));
    let (release, wait) = oneshot::channel::<()>();
    let first_order = Arc::clone(&order);
    let mut first = Box::pin(with_credential_lock_in(
        API,
        home,
        "first",
        move |_| async move {
            first_order.lock().unwrap().push(1);
            wait.await.unwrap();
            Ok::<_, &'static str>(())
        },
    ));
    start_pending(first.as_mut()).await;
    let second_order = Arc::clone(&order);
    let mut second = Box::pin(with_credential_lock_in(
        API,
        home,
        "second",
        move |_| async move {
            second_order.lock().unwrap().push(2);
            Ok::<_, &'static str>(())
        },
    ));
    start_pending(second.as_mut()).await;
    let third_order = Arc::clone(&order);
    let mut third = Box::pin(with_credential_lock_in(
        API,
        home,
        "third",
        move |_| async move {
            third_order.lock().unwrap().push(3);
            Ok::<_, &'static str>(())
        },
    ));
    start_pending(third.as_mut()).await;
    release.send(()).unwrap();
    let (first, second, third) = tokio::join!(first, second, third);
    first.unwrap();
    second.unwrap();
    third.unwrap();
    assert_eq!(*order.lock().unwrap(), [1, 2, 3]);
}

#[tokio::test]
async fn nested_calls_share_the_outer_lease() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    assert!(held_credential_lease_in(API, home).unwrap().is_none());
    with_credential_lock_in(API, home, "outer", |outer| async move {
        assert!(held_credential_lease_in(API, home).unwrap().unwrap() == outer);
        let expected = outer.clone();
        with_credential_lock_in(API, home, "inner", |inner| async move {
            assert!(inner == expected);
            Ok::<_, &'static str>(())
        })
        .await
        .unwrap();
        Ok::<_, &'static str>(())
    })
    .await
    .unwrap();
    assert!(held_credential_lease_in(API, home).unwrap().is_none());
}

#[tokio::test]
async fn explicitly_scoped_spawn_shares_the_outer_lease() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap().to_owned();
    let child_home = home.clone();
    with_credential_lock_in(API, &home, "outer", |outer| async move {
        tokio::spawn(credential_lock_scope(async move {
            let held = held_credential_lease_in(API, &child_home).unwrap().unwrap();
            assert!(held == outer);
            with_credential_lock_in(API, &child_home, "inner", |inner| async move {
                assert!(inner == held);
                Ok::<_, &'static str>(())
            })
            .await
            .unwrap();
        }))
        .await
        .unwrap();
        Ok::<_, &'static str>(())
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn spawned_scope_cannot_reuse_a_released_lease() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap().to_owned();
    let child_home = home.clone();
    let (start, wait) = oneshot::channel::<()>();
    let child = with_credential_lock_in(API, &home, "outer", |_| async move {
        let child = tokio::spawn(credential_lock_scope(async move {
            wait.await.unwrap();
            assert!(
                held_credential_lease_in(API, &child_home)
                    .unwrap()
                    .is_none()
            );
            with_credential_lock_in(API, &child_home, "after", |_| async {
                Ok::<_, &'static str>("reacquired")
            })
            .await
            .unwrap()
        }));
        Ok::<_, &'static str>(child)
    })
    .await
    .unwrap();
    start.send(()).unwrap();
    assert_eq!(child.await.unwrap(), "reacquired");
}

#[tokio::test]
async fn cancelled_outer_keeps_the_lock_until_scoped_child_finishes() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap().to_owned();
    let outer_home = home.clone();
    let child_home = home.clone();
    let (entered, child_entered) = oneshot::channel::<()>();
    let (release, child_release) = oneshot::channel::<()>();
    let (child_sender, child_receiver) = oneshot::channel();
    let outer = tokio::spawn(async move {
        with_credential_lock_in(API, &outer_home, "outer", |_| async move {
            let child = tokio::spawn(credential_lock_scope(async move {
                with_credential_lock_in(API, &child_home, "inner", |_| async move {
                    entered.send(()).unwrap();
                    child_release.await.unwrap();
                    Ok::<_, &'static str>(())
                })
                .await
                .unwrap();
            }));
            child_sender.send(child).unwrap();
            std::future::pending::<Result<(), &'static str>>().await
        })
        .await
    });
    let child = child_receiver.await.unwrap();
    child_entered.await.unwrap();
    outer.abort();
    assert!(outer.await.unwrap_err().is_cancelled());
    let mut waiter = Box::pin(with_credential_lock_in(API, &home, "waiter", |_| async {
        Ok::<_, &'static str>("entered")
    }));
    start_pending(waiter.as_mut()).await;
    release.send(()).unwrap();
    child.await.unwrap();
    assert_eq!(waiter.await.unwrap(), "entered");
}

#[tokio::test]
async fn failed_action_releases_the_lock_for_the_next_waiter() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let (release, wait) = oneshot::channel::<()>();
    let mut first = Box::pin(with_credential_lock_in(
        API,
        home,
        "first",
        |_| async move {
            wait.await.unwrap();
            Err::<(), _>("action failed")
        },
    ));
    start_pending(first.as_mut()).await;
    let mut second = Box::pin(with_credential_lock_in(API, home, "second", |_| async {
        Ok::<_, &'static str>("entered")
    }));
    start_pending(second.as_mut()).await;
    release.send(()).unwrap();
    let (first, second) = tokio::join!(first, second);
    assert!(matches!(
        first,
        Err(CredentialLockError::Action("action failed"))
    ));
    assert_eq!(second.unwrap(), "entered");
}

#[tokio::test]
async fn cancelling_the_holder_releases_its_file_and_queue_turn() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let (_release, wait) = oneshot::channel::<()>();
    let mut holder = Box::pin(with_credential_lock_in(
        API,
        home,
        "holder",
        |_| async move {
            wait.await.unwrap();
            Ok::<_, &'static str>(())
        },
    ));
    start_pending(holder.as_mut()).await;
    let mut waiter = Box::pin(with_credential_lock_in(API, home, "waiter", |_| async {
        Ok::<_, &'static str>("entered")
    }));
    start_pending(waiter.as_mut()).await;
    drop(holder);
    assert_eq!(waiter.await.unwrap(), "entered");
    assert!(!credential_lock_paths_in(API, home).unwrap().lock.exists());
}

#[tokio::test(start_paused = true)]
async fn stuck_holder_times_out_without_poisoning_the_queue() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let (release, wait) = oneshot::channel::<()>();
    let mut holder = Box::pin(with_credential_lock_in(
        API,
        home,
        "holder",
        |_| async move {
            wait.await.unwrap();
            Ok::<_, &'static str>(())
        },
    ));
    start_pending(holder.as_mut()).await;
    let mut waiter = Box::pin(with_credential_lock_in(API, home, "waiter", |_| async {
        Ok::<_, &'static str>(())
    }));
    start_pending(waiter.as_mut()).await;
    tokio::time::advance(std::time::Duration::from_secs(16)).await;
    assert!(matches!(
        waiter.await,
        Err(CredentialLockError::Lock(LockError::Busy(_)))
    ));
    release.send(()).unwrap();
    holder.await.unwrap();
    with_credential_lock_in(API, home, "after", |_| async { Ok::<_, &'static str>(()) })
        .await
        .unwrap();
}

/// A clock that advances only by the lock's own retry sleeps (omo 59a3b394a5).
struct RetryClock {
    now: Mutex<i64>,
    sleeps: Mutex<u32>,
}

impl LockClock for RetryClock {
    fn now_ms(&self) -> i64 {
        *self.now.lock().expect("clock mutex poisoned")
    }

    fn sleep(&self, ms: u64) {
        *self.sleeps.lock().expect("clock mutex poisoned") += 1;
        *self.now.lock().expect("clock mutex poisoned") += ms as i64;
    }
}

#[tokio::test]
async fn old_torn_record_is_reclaimed_before_action() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let paths = credential_lock_paths_in(API, home).unwrap();
    std::fs::create_dir_all(&paths.directory).unwrap();
    std::fs::write(&paths.lock, "").unwrap();
    filetime::set_file_mtime(&paths.lock, filetime::FileTime::from_unix_time(1, 0)).unwrap();
    let result = with_credential_lock_in(API, home, "owner", |_| async {
        Ok::<_, &'static str>("entered")
    })
    .await
    .unwrap();
    assert_eq!(result, "entered");
    assert!(!paths.lock.exists());
}

#[tokio::test]
async fn a_fresh_torn_record_waits_out_the_bound_on_the_injected_clock() {
    use account_core::credential_lock::IN_PROCESS_WAIT_MS;

    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let paths = credential_lock_paths_in(API, home).unwrap();
    std::fs::create_dir_all(&paths.directory).unwrap();
    std::fs::write(&paths.lock, "").unwrap();
    let fresh = filetime::FileTime::from_unix_time(chrono::Utc::now().timestamp() - 1, 0);
    filetime::set_file_mtime(&paths.lock, fresh).unwrap();
    let now_ms = chrono::Utc::now().timestamp_millis();
    let clock = Arc::new(RetryClock {
        now: Mutex::new(now_ms),
        sleeps: Mutex::new(0),
    });
    let options = CredentialLockWaitOptions {
        clock: Some(clock.clone()),
    };
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        with_credential_lock_in_with_clock(
            API,
            home,
            "owner",
            |_| async { Ok::<_, &'static str>("unreachable") },
            &options,
        ),
    )
    .await
    .expect("injected-clock acquire must reach its bound, not loop forever")
    .unwrap_or_else(|error| Err(error));
    assert!(matches!(
        result,
        Err(CredentialLockError::Lock(LockError::Busy(_)))
    ));
    // The 15 s bound is carried entirely by the lock's own 50 ms retry sleeps on this clock.
    assert_eq!(
        *clock.sleeps.lock().expect("clock mutex poisoned"),
        (IN_PROCESS_WAIT_MS / 50 + 1) as u32
    );
    assert!(paths.lock.exists(), "the fresh record was never reclaimed");
}

#[tokio::test]
async fn filesystem_failure_is_returned_before_action_runs() {
    let root = tempfile::tempdir().unwrap();
    let home = root.path().join("not-a-directory");
    std::fs::write(&home, "file").unwrap();
    let ran = std::sync::atomic::AtomicBool::new(false);
    let result = with_credential_lock_in(API, home.to_str().unwrap(), "owner", |_| async {
        ran.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok::<_, &'static str>(())
    })
    .await;
    assert!(matches!(
        result,
        Err(CredentialLockError::Lock(LockError::Io(_)))
    ));
    assert!(!ran.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn action_and_release_errors_are_both_reported() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let path = credential_lock_paths_in(API, home).unwrap().lock;
    let result = with_credential_lock_in(API, home, "owner", |_| async move {
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        Err::<(), _>("action failed")
    })
    .await;
    assert!(matches!(
        result,
        Err(CredentialLockError::ActionAndRelease {
            action: "action failed",
            release: LockError::Io(_)
        })
    ));
}

#[tokio::test]
async fn replaced_record_is_reported_as_lease_lost() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let path = credential_lock_paths_in(API, home).unwrap().lock;
    let action_path = path.clone();
    let result = with_credential_lock_in(API, home, "owner", |_| async move {
        std::fs::write(&action_path, "intruder").unwrap();
        Ok::<_, &'static str>(())
    })
    .await;
    assert!(matches!(
        result,
        Err(CredentialLockError::Lock(LockError::LeaseLost))
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "intruder");
}

#[tokio::test]
async fn old_non_utf8_record_is_reclaimed_before_action() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let paths = credential_lock_paths_in(API, home).unwrap();
    std::fs::create_dir_all(&paths.directory).unwrap();
    std::fs::write(&paths.lock, [0xff_u8, 0xfe, 0x00, 0x80]).unwrap();
    filetime::set_file_mtime(&paths.lock, filetime::FileTime::from_unix_time(1, 0)).unwrap();
    let result = with_credential_lock_in(API, home, "owner", |_| async {
        Ok::<_, &'static str>("entered")
    })
    .await
    .unwrap();
    assert_eq!(result, "entered");
    assert!(!paths.lock.exists());
}
