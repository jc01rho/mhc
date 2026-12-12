use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, Weak};
use std::time::Duration;

use tokio::sync::{OwnedMutexGuard, watch};
use tokio::time::Instant;

use super::guard::{self, Reclaim};
use super::holder::busy_holder;
use super::lease::CredentialLockLease;
use super::record;
use super::{
    CredentialLockError, CredentialLockWaitOptions, IN_PROCESS_POLL_MS, IN_PROCESS_WAIT_MS,
    LockClock, LockError, credential_lock_paths_in, same_process_holder,
};

/// The real clock: monotonic, so a wall rollback or forward jump cannot stretch or shrink the
/// wait bound (the old `Instant` deadline behaved this way).
struct RealLockClock {
    started: Instant,
}

impl RealLockClock {
    fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl LockClock for RealLockClock {
    fn now_ms(&self) -> i64 {
        i64::try_from(self.started.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    fn sleep(&self, ms: u64) {
        std::thread::sleep(Duration::from_millis(ms));
    }
}

fn real_clock() -> std::sync::Arc<dyn LockClock> {
    std::sync::Arc::new(RealLockClock::new())
}
use crate::account_home::account_home;
use crate::protocol::SignInError;

tokio::task_local! {
    static HELD: HashMap<PathBuf, CredentialLockLease>;
}

struct Queue {
    turn: Arc<tokio::sync::Mutex<()>>,
    held_since: watch::Sender<Option<Instant>>,
}

static QUEUES: LazyLock<Mutex<HashMap<PathBuf, Weak<Queue>>>> = LazyLock::new(Mutex::default);

struct ActiveLock {
    lease: Option<CredentialLockLease>,
    queue: Arc<Queue>,
    turn: Option<OwnedMutexGuard<()>>,
}

impl ActiveLock {
    async fn finish(mut self) -> Result<(), LockError> {
        if let Some(lease) = &self.lease {
            lease.wait_until_idle().await?;
        }
        let Some(lease) = self.lease.take() else {
            return Err(LockError::LeaseLost);
        };
        let result = lease.release();
        self.queue.held_since.send_replace(None);
        result
    }
}

impl Drop for ActiveLock {
    fn drop(&mut self) {
        if let Some(lease) = self.lease.take() {
            let cleanup_lease = lease.clone();
            let queue = Arc::clone(&self.queue);
            let turn = self.turn.take();
            let cleanup = Box::new(move || {
                if let Err(error) = cleanup_lease.release() {
                    eprintln!("credential lock cleanup failed: {error}");
                }
                queue.held_since.send_replace(None);
                drop(turn);
            });
            if let Err(error) = lease.release_when_idle(cleanup) {
                eprintln!("credential lock deferred cleanup failed: {error}");
            }
        }
    }
}

pub fn held_credential_lease(api: &str) -> Result<Option<CredentialLockLease>, SignInError> {
    held_credential_lease_in(api, &account_home())
}

pub fn held_credential_lease_in(
    api: &str,
    home: &str,
) -> Result<Option<CredentialLockLease>, SignInError> {
    let path = credential_lock_paths_in(api, home)?.lock;
    let lease = HELD
        .try_with(|held| held.get(&path).cloned())
        .ok()
        .flatten();
    match lease {
        Some(lease)
            if lease
                .is_active()
                .map_err(|error| SignInError::new(error.to_string(), false))? =>
        {
            Ok(Some(lease))
        }
        Some(_) | None => Ok(None),
    }
}

pub fn credential_lock_scope<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let held = HELD.try_with(Clone::clone).unwrap_or_default();
    HELD.scope(held, future)
}

pub async fn with_credential_lock<T, E, F, Fut>(
    api: &str,
    action: F,
) -> Result<T, CredentialLockError<E>>
where
    F: FnOnce(CredentialLockLease) -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    with_credential_lock_in(api, &account_home(), "cli-session", action).await
}

pub async fn with_credential_lock_in_with_clock<T, E, F, Fut>(
    api: &str,
    home: &str,
    owner_tag: &str,
    action: F,
    options: &CredentialLockWaitOptions,
) -> Result<T, CredentialLockError<E>>
where
    F: FnOnce(CredentialLockLease) -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    with_credential_lock_in_clocked(api, home, owner_tag, action, options).await
}

pub async fn with_credential_lock_in<T, E, F, Fut>(
    api: &str,
    home: &str,
    owner_tag: &str,
    action: F,
) -> Result<T, CredentialLockError<E>>
where
    F: FnOnce(CredentialLockLease) -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    with_credential_lock_in_clocked(
        api,
        home,
        owner_tag,
        action,
        &CredentialLockWaitOptions::default(),
    )
    .await
}

async fn with_credential_lock_in_clocked<T, E, F, Fut>(
    api: &str,
    home: &str,
    owner_tag: &str,
    action: F,
    options: &CredentialLockWaitOptions,
) -> Result<T, CredentialLockError<E>>
where
    F: FnOnce(CredentialLockLease) -> Fut,
    Fut: Future<Output = Result<T, E>>,
{
    let paths = credential_lock_paths_in(api, home)
        .map_err(|error| CredentialLockError::Lock(LockError::InvalidOrigin(error)))?;
    let mut held = HELD.try_with(Clone::clone).unwrap_or_default();
    if let Some(lease) = held.get(&paths.lock).cloned() {
        if let Some(_reentry) = lease.reenter().map_err(CredentialLockError::Lock)? {
            return action(lease).await.map_err(CredentialLockError::Action);
        }
        held.remove(&paths.lock);
    }
    let clock = options.clock.clone().unwrap_or_else(real_clock);
    let active = acquire(
        &paths.directory,
        &paths.lock,
        owner_tag,
        clock.as_ref(),
        options.clock.is_none(),
    )
    .await
    .map_err(CredentialLockError::Lock)?;
    let lease = active
        .lease
        .as_ref()
        .ok_or(CredentialLockError::Lock(LockError::LeaseLost))?
        .clone();
    held.insert(paths.lock, lease.clone());
    let result = HELD.scope(held, action(lease)).await;
    let release = active.finish().await;
    match (result, release) {
        (Ok(value), Ok(())) => Ok(value),
        (Ok(_), Err(error)) => Err(CredentialLockError::Lock(error)),
        (Err(error), Ok(())) => Err(CredentialLockError::Action(error)),
        (Err(action), Err(release)) => {
            Err(CredentialLockError::ActionAndRelease { action, release })
        }
    }
}

fn queue_for(path: &Path) -> Result<Arc<Queue>, LockError> {
    let mut queues = QUEUES.lock().map_err(|_| LockError::RegistryPoisoned)?;
    queues.retain(|_, queue| queue.strong_count() != 0);
    if let Some(queue) = queues.get(path).and_then(Weak::upgrade) {
        return Ok(queue);
    }
    let queue = Arc::new(Queue {
        turn: Arc::new(tokio::sync::Mutex::new(())),
        held_since: watch::channel(None).0,
    });
    queues.insert(path.to_path_buf(), Arc::downgrade(&queue));
    Ok(queue)
}

async fn take_turn(queue: &Arc<Queue>, path: &Path) -> Result<OwnedMutexGuard<()>, LockError> {
    let mut changes = queue.held_since.subscribe();
    let waiting = Arc::clone(&queue.turn).lock_owned();
    let wait =
        Duration::from_millis(u64::try_from(IN_PROCESS_WAIT_MS).map_err(std::io::Error::other)?);
    tokio::pin!(waiting);
    loop {
        let held_since = *changes.borrow_and_update();
        if let Some(started) = held_since {
            tokio::select! {
                guard = &mut waiting => return Ok(guard),
                changed = changes.changed() => {
                    changed.map_err(|_| LockError::RegistryPoisoned)?;
                }
                () = tokio::time::sleep_until(started + wait) => {
                    if *changes.borrow() == Some(started) {
                        let held_ms = i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX);
                        return Err(LockError::Busy(same_process_holder(
                            &path.display().to_string(),
                            held_ms,
                            std::process::id(),
                        )));
                    }
                }
            }
        } else {
            tokio::select! {
                guard = &mut waiting => return Ok(guard),
                changed = changes.changed() => {
                    changed.map_err(|_| LockError::RegistryPoisoned)?;
                }
            }
        }
    }
}

async fn acquire(
    directory: &Path,
    path: &Path,
    owner_tag: &str,
    clock: &dyn LockClock,
    is_real_time: bool,
) -> Result<ActiveLock, LockError> {
    let queue = queue_for(path)?;
    let turn = take_turn(&queue, path).await?;
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)?;
    let started = clock.now_ms();
    loop {
        if clock.now_ms().saturating_sub(started) > IN_PROCESS_WAIT_MS {
            return Err(LockError::Busy(busy_holder(path)?));
        }
        let owner_record = record::make_record(owner_tag, std::process::id())?;
        if record::publish(path, &owner_record)? {
            let lease =
                CredentialLockLease::new(path.to_path_buf(), owner_record, owner_tag.to_owned());
            queue.held_since.send_replace(Some(Instant::now()));
            return Ok(ActiveLock {
                lease: Some(lease),
                queue,
                turn: Some(turn),
            });
        }
        match guard::reap(path)? {
            Reclaim::Removed | Reclaim::Absent => continue,
            Reclaim::Changed | Reclaim::Busy => {
                let poll_ms = u64::try_from(IN_PROCESS_POLL_MS).map_err(std::io::Error::other)?;
                if is_real_time {
                    // Real clock: yield asynchronously so a current-thread runtime keeps
                    // polling other tasks (a blocking sleep here starved contenders sharing
                    // the runtime in process tests).
                    tokio::time::sleep(Duration::from_millis(poll_ms)).await;
                } else {
                    // Injected clock: advance its counter by the retry sleep so the deadline is
                    // carried entirely by the waiter's own retries. No runtime yield here: the
                    // counter IS the time, and a real-time yield would let the wall-clock test
                    // timeout fire before the virtual bound is ever reached. An injected clock
                    // must therefore be a test clock whose `sleep` does not block.
                    clock.sleep(poll_ms);
                }
            }
        }
    }
}
