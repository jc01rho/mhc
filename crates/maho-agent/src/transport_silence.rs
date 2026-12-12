//! Port of senpi `packages/agent/src/transport-silence.ts`.
//!
//! Transport-silence bound for one provider request (senpi#4608). Routes that keep a thinking
//! request alive do not go a minute without bytes, so a request that receives none for the
//! bound is dead and ends with a retryable stall. Every route reports a visible wait once
//! bytes have stopped for [`TRANSPORT_SILENCE_NOTICE_MS`], and clears it with the next byte
//! or the end of the request.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::time::Instant;

/// How long without bytes before the provider wait is shown (senpi#4608).
pub const TRANSPORT_SILENCE_NOTICE_MS: u64 = 15_000;

/// A provider request that received no bytes at all for the bound. The wording keeps
/// "timed out" so the retryable-error classifier treats it like the other stream bounds.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error(
    "Provider transport went silent and timed out after {timeout_ms}ms (raise transportSilenceTimeoutMs: retry.provider.transportSilenceTimeoutMs in senpi settings; 0 disables)"
)]
pub struct StreamTransportSilentError {
    pub timeout_ms: u64,
}

/// The `name` a `StreamTransportSilentError` carries as an abort-signal reason; the error itself
/// rides along as the reason's payload.
pub const STREAM_TRANSPORT_SILENT_ERROR_NAME: &str = "StreamTransportSilentError";

impl StreamTransportSilentError {
    pub fn new(timeout_ms: u64) -> Self {
        Self { timeout_ms }
    }

    pub fn message(&self) -> String {
        self.to_string()
    }

    /// The reason the loop aborts its provider request with.
    pub fn into_abort_reason(self) -> maho_ai::utils::abort::AbortReason {
        maho_ai::utils::abort::AbortReason::new(STREAM_TRANSPORT_SILENT_ERROR_NAME, self.message())
            .with_payload(self)
    }
}

/// `silent_since` is when the last byte arrived while the wait is shown, and `None` once it
/// clears (epoch milliseconds, matching the TS `Date.now()` value).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportSilenceStatus {
    pub silent_since: Option<i64>,
}

fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// The `onTransportSilence` listener type (senpi#4608).
pub type TransportSilenceListener = Arc<dyn Fn(TransportSilenceStatus) + Send + Sync>;
type ExpireListener = Arc<dyn Fn(StreamTransportSilentError) + Send + Sync>;

/// One provider request's silence watch. `activity` is called on every received byte (public
/// event or keep-alive); `dispose` (or drop) ends the watch and clears a shown wait.
pub struct TransportSilenceWatch {
    state: Arc<Mutex<SilenceState>>,
}

struct SilenceState {
    last_activity: Instant,
    last_activity_ms: i64,
    wait_shown: bool,
    disposed: bool,
    notice_handle: Option<tokio::task::AbortHandle>,
    expiry_handle: Option<tokio::task::AbortHandle>,
    on_expire: ExpireListener,
    on_status: Option<TransportSilenceListener>,
}

fn lock(state: &Mutex<SilenceState>) -> MutexGuard<'_, SilenceState> {
    state
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// How long the request has been silent, by the clock the timers sleep on.
fn silent_ms(state: &SilenceState) -> u64 {
    u64::try_from(state.last_activity.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Timers re-arm lazily when they fire, so a stream of bytes costs no timer churn.
fn spawn_notice(state: Arc<Mutex<SilenceState>>, delay_ms: u64) {
    let task_state = Arc::clone(&state);
    let deadline = Instant::now() + Duration::from_millis(delay_ms);
    let handle = tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        let shown = {
            let mut guard = lock(&task_state);
            if guard.disposed {
                return;
            }
            let silent = silent_ms(&guard);
            if silent < TRANSPORT_SILENCE_NOTICE_MS {
                drop(guard);
                spawn_notice(task_state, TRANSPORT_SILENCE_NOTICE_MS - silent);
                return;
            }
            guard.wait_shown = true;
            guard.on_status.clone().map(|listener| {
                (
                    listener,
                    TransportSilenceStatus {
                        silent_since: Some(guard.last_activity_ms),
                    },
                )
            })
        };
        if let Some((listener, status)) = shown {
            listener(status);
        }
    });
    lock(&state).notice_handle = Some(handle.abort_handle());
}

fn spawn_expiry(state: Arc<Mutex<SilenceState>>, bound: u64, delay_ms: u64) {
    let task_state = Arc::clone(&state);
    let deadline = Instant::now() + Duration::from_millis(delay_ms);
    let handle = tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        let expire = {
            let guard = lock(&task_state);
            if guard.disposed {
                return;
            }
            let silent = silent_ms(&guard);
            if silent < bound {
                drop(guard);
                spawn_expiry(task_state, bound, bound - silent);
                return;
            }
            Arc::clone(&guard.on_expire)
        };
        expire(StreamTransportSilentError::new(bound));
    });
    lock(&state).expiry_handle = Some(handle.abort_handle());
}

/// Ends the watch: cancels both timers and returns the listener that must hear the wait clear,
/// when one was shown.
fn finish(state: &Mutex<SilenceState>) -> Option<TransportSilenceListener> {
    let mut guard = lock(state);
    if guard.disposed {
        return None;
    }
    guard.disposed = true;
    if let Some(handle) = guard.notice_handle.take() {
        handle.abort();
    }
    if let Some(handle) = guard.expiry_handle.take() {
        handle.abort();
    }
    if guard.wait_shown {
        guard.on_status.clone()
    } else {
        None
    }
}

impl TransportSilenceWatch {
    pub fn new(
        timeout_ms: Option<u64>,
        on_expire: impl Fn(StreamTransportSilentError) + Send + Sync + 'static,
        on_status: Option<impl Fn(TransportSilenceStatus) + Send + Sync + 'static>,
    ) -> Self {
        let has_status = on_status.is_some();
        let state = Arc::new(Mutex::new(SilenceState {
            last_activity: Instant::now(),
            last_activity_ms: now_ms(),
            wait_shown: false,
            disposed: false,
            notice_handle: None,
            expiry_handle: None,
            on_expire: Arc::new(on_expire),
            on_status: on_status.map(|listener| Arc::new(listener) as TransportSilenceListener),
        }));
        if has_status {
            spawn_notice(Arc::clone(&state), TRANSPORT_SILENCE_NOTICE_MS);
        }
        if let Some(bound) = timeout_ms {
            spawn_expiry(Arc::clone(&state), bound, bound);
        }
        Self { state }
    }

    /// Record a received byte: re-arms both timers (lazily) and clears a shown wait.
    pub fn activity(&self) {
        let cleared = {
            let mut guard = lock(&self.state);
            if guard.disposed {
                return;
            }
            guard.last_activity = Instant::now();
            guard.last_activity_ms = now_ms();
            if guard.wait_shown {
                guard.wait_shown = false;
                guard.on_status.clone()
            } else {
                None
            }
        };
        if let Some(listener) = cleared {
            listener(TransportSilenceStatus { silent_since: None });
            spawn_notice(Arc::clone(&self.state), TRANSPORT_SILENCE_NOTICE_MS);
        }
    }

    /// End the watch: cancels timers and clears a shown wait.
    pub fn dispose(&self) {
        if let Some(listener) = finish(&self.state) {
            listener(TransportSilenceStatus { silent_since: None });
        }
    }
}

impl Drop for TransportSilenceWatch {
    fn drop(&mut self) {
        if let Some(listener) = finish(&self.state) {
            listener(TransportSilenceStatus { silent_since: None });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    type Statuses = Arc<Mutex<Vec<Option<i64>>>>;

    fn recorder() -> (
        Statuses,
        impl Fn(TransportSilenceStatus) + Send + Sync + 'static,
    ) {
        let statuses: Statuses = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&statuses);
        (statuses, move |status: TransportSilenceStatus| {
            sink.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(status.silent_since);
        })
    }

    fn seen(statuses: &Statuses) -> Vec<bool> {
        statuses
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .map(Option::is_some)
            .collect()
    }

    /// Lets the timer tasks the paused clock just woke run to their next await.
    async fn settle_tasks() {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_silent_request_expires_before_the_wait_is_shown() {
        let (expired_tx, expired_rx) =
            tokio::sync::oneshot::channel::<StreamTransportSilentError>();
        let expired_tx = Mutex::new(Some(expired_tx));
        let (statuses, on_status) = recorder();
        let watch = TransportSilenceWatch::new(
            Some(30),
            move |error| {
                if let Some(tx) = expired_tx
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .take()
                {
                    let _ = tx.send(error);
                }
            },
            Some(on_status),
        );
        let error = tokio::time::timeout(Duration::from_secs(5), expired_rx)
            .await
            .expect("the bound fires")
            .expect("expiry delivered");
        assert_eq!(error.timeout_ms, 30);
        // The bound (30ms) ends the request long before the 15s notice.
        assert_eq!(seen(&statuses), Vec::<bool>::new());
        watch.dispose();
        assert_eq!(seen(&statuses), Vec::<bool>::new());
    }

    #[tokio::test(start_paused = true)]
    async fn activity_rearms_the_bound_until_the_bytes_stop() {
        let expired = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&expired);
        let watch = TransportSilenceWatch::new(
            Some(40),
            move |_error: StreamTransportSilentError| flag.store(true, Ordering::SeqCst),
            None::<fn(TransportSilenceStatus)>,
        );
        for _ in 0..20 {
            tokio::time::advance(Duration::from_millis(10)).await;
            settle_tasks().await;
            watch.activity();
        }
        assert!(
            !expired.load(Ordering::SeqCst),
            "bytes kept the request alive"
        );
        tokio::time::advance(Duration::from_millis(41)).await;
        settle_tasks().await;
        assert!(
            expired.load(Ordering::SeqCst),
            "silence past the bound ends it"
        );
        watch.dispose();
    }

    #[tokio::test(start_paused = true)]
    async fn the_wait_shows_after_the_notice_and_clears_on_the_next_byte_or_drop() {
        let (statuses, on_status) = recorder();
        let watch = TransportSilenceWatch::new(
            None,
            |_error: StreamTransportSilentError| {},
            Some(on_status),
        );
        tokio::time::advance(Duration::from_millis(TRANSPORT_SILENCE_NOTICE_MS - 1)).await;
        settle_tasks().await;
        assert_eq!(seen(&statuses), Vec::<bool>::new());
        tokio::time::advance(Duration::from_millis(1)).await;
        settle_tasks().await;
        assert_eq!(seen(&statuses), vec![true]);
        watch.activity();
        assert_eq!(seen(&statuses), vec![true, false]);
        tokio::time::advance(Duration::from_millis(TRANSPORT_SILENCE_NOTICE_MS)).await;
        settle_tasks().await;
        assert_eq!(seen(&statuses), vec![true, false, true]);
        drop(watch);
        assert_eq!(seen(&statuses), vec![true, false, true, false]);
    }
}
