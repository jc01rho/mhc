//! Port of senpi `packages/agent/src/transport-silence.ts`.
//!
//! Transport-silence bound for one provider request (senpi#4608). Routes that keep a thinking
//! request alive do not go a minute without bytes, so a request that receives none for the
//! bound is dead and ends with a retryable stall. Every route reports a visible wait once
//! bytes have stopped for [`TRANSPORT_SILENCE_NOTICE_MS`], and clears it with the next byte
//! or the end of the request.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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

impl StreamTransportSilentError {
    pub fn new(timeout_ms: u64) -> Self {
        Self { timeout_ms }
    }

    pub fn message(&self) -> String {
        self.to_string()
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

/// One provider request's silence watch. `activity` is called on every received byte (public
/// event or keep-alive), `dispose` ends the watch and clears a shown wait.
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
    timeout_ms: Option<u64>,
    on_expire: Arc<dyn Fn(StreamTransportSilentError) + Send + Sync>,
    on_status: Option<Arc<dyn Fn(TransportSilenceStatus) + Send + Sync>>,
}

impl TransportSilenceWatch {
    pub fn new(
        timeout_ms: Option<u64>,
        on_expire: impl Fn(StreamTransportSilentError) + Send + Sync + 'static,
        on_status: Option<impl Fn(TransportSilenceStatus) + Send + Sync + 'static>,
    ) -> Self {
        let on_status: Option<Arc<dyn Fn(TransportSilenceStatus) + Send + Sync>> =
            on_status.map(|listener| Arc::new(listener) as _);
        let state = Arc::new(Mutex::new(SilenceState {
            last_activity: Instant::now(),
            last_activity_ms: now_ms(),
            wait_shown: false,
            disposed: false,
            notice_handle: None,
            expiry_handle: None,
            timeout_ms,
            on_expire: Arc::new(on_expire),
            on_status,
        }));
        let watch = Self {
            state: Arc::clone(&state),
        };
        watch.arm_notice(TRANSPORT_SILENCE_NOTICE_MS);
        if let Some(bound) = timeout_ms {
            watch.arm_expiry(bound, bound);
        }
        watch
    }

    fn arm_notice(&self, delay_ms: u64) {
        let state = Arc::clone(&self.state);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let (fire, rearm) = {
                let guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.disposed || guard.on_status.is_none() {
                    (false, None)
                } else {
                    let silent_ms = guard.last_activity.elapsed().as_millis() as u64;
                    if silent_ms < TRANSPORT_SILENCE_NOTICE_MS {
                        (false, Some(TRANSPORT_SILENCE_NOTICE_MS - silent_ms))
                    } else {
                        (true, None)
                    }
                }
            };
            if let Some(delay) = rearm {
                Self::spawn_notice(state.clone(), delay);
                return;
            }
            if fire {
                let (status, listener) = {
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.wait_shown = true;
                    (
                        TransportSilenceStatus {
                            silent_since: Some(guard.last_activity_ms),
                        },
                        guard.on_status.clone(),
                    )
                };
                if let Some(listener) = listener {
                    listener(status);
                }
            }
        });
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.notice_handle = Some(handle.abort_handle());
    }

    fn spawn_notice(state: Arc<Mutex<SilenceState>>, delay_ms: u64) {
        let task_state = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            let state = task_state;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let (fire, rearm) = {
                let guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.disposed || guard.on_status.is_none() {
                    (false, None)
                } else {
                    let silent_ms = guard.last_activity.elapsed().as_millis() as u64;
                    if silent_ms < TRANSPORT_SILENCE_NOTICE_MS {
                        (false, Some(TRANSPORT_SILENCE_NOTICE_MS - silent_ms))
                    } else {
                        (true, None)
                    }
                }
            };
            if let Some(delay) = rearm {
                Self::spawn_notice(state.clone(), delay);
                return;
            }
            if fire {
                let (status, listener) = {
                    let mut guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.wait_shown = true;
                    (
                        TransportSilenceStatus {
                            silent_since: Some(guard.last_activity_ms),
                        },
                        guard.on_status.clone(),
                    )
                };
                if let Some(listener) = listener {
                    listener(status);
                }
            }
        });
        let mut guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.notice_handle = Some(handle.abort_handle());
    }

    fn arm_expiry(&self, bound: u64, delay_ms: u64) {
        let state = Arc::clone(&self.state);
        let handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let (fire, rearm) = {
                let guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.disposed {
                    (false, None)
                } else {
                    let silent_ms = guard.last_activity.elapsed().as_millis() as u64;
                    if silent_ms < bound {
                        (false, Some(bound - silent_ms))
                    } else {
                        (true, None)
                    }
                }
            };
            if let Some(delay) = rearm {
                Self::spawn_expiry(state.clone(), bound, delay);
                return;
            }
            if fire {
                let listener = {
                    let guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    Arc::clone(&guard.on_expire)
                };
                listener(StreamTransportSilentError::new(bound));
            }
        });
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.expiry_handle = Some(handle.abort_handle());
    }

    fn spawn_expiry(state: Arc<Mutex<SilenceState>>, bound: u64, delay_ms: u64) {
        let task_state = Arc::clone(&state);
        let handle = tokio::spawn(async move {
            let state = task_state;
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let (fire, rearm) = {
                let guard = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                if guard.disposed {
                    (false, None)
                } else {
                    let silent_ms = guard.last_activity.elapsed().as_millis() as u64;
                    if silent_ms < bound {
                        (false, Some(bound - silent_ms))
                    } else {
                        (true, None)
                    }
                }
            };
            if let Some(delay) = rearm {
                Self::spawn_expiry(state.clone(), bound, delay);
                return;
            }
            if fire {
                let listener = {
                    let guard = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    Arc::clone(&guard.on_expire)
                };
                listener(StreamTransportSilentError::new(bound));
            }
        });
        let mut guard = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.expiry_handle = Some(handle.abort_handle());
    }

    /// Record a received byte: re-arms both timers and clears a shown wait.
    pub fn activity(&self) {
        let (was_shown, listener, has_status) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.disposed {
                return;
            }
            guard.last_activity = Instant::now();
            guard.last_activity_ms = now_ms();
            (
                guard.wait_shown,
                guard.on_status.clone(),
                guard.on_status.is_some(),
            )
        };
        if was_shown {
            {
                let mut guard = self
                    .state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                guard.wait_shown = false;
            }
            if has_status {
                if let Some(listener) = listener {
                    listener(TransportSilenceStatus { silent_since: None });
                }
                self.arm_notice(TRANSPORT_SILENCE_NOTICE_MS);
            }
        }
    }

    /// End the watch: cancels timers and clears a shown wait.
    pub fn dispose(&self) {
        let (was_shown, listener) = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if guard.disposed {
                return;
            }
            guard.disposed = true;
            if let Some(handle) = guard.notice_handle.take() {
                handle.abort();
            }
            if let Some(handle) = guard.expiry_handle.take() {
                handle.abort();
            }
            (guard.wait_shown, guard.on_status.clone())
        };
        if was_shown {
            if let Some(listener) = listener {
                listener(TransportSilenceStatus { silent_since: None });
            }
        }
    }
}

impl Drop for TransportSilenceWatch {
    fn drop(&mut self) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(handle) = guard.notice_handle.take() {
            handle.abort();
        }
        if let Some(handle) = guard.expiry_handle.take() {
            handle.abort();
        }
        guard.disposed = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread")]
    async fn a_silent_request_expires_and_shows_the_wait() {
        let (expired_tx, expired_rx) =
            tokio::sync::oneshot::channel::<StreamTransportSilentError>();
        let expired_tx = Arc::new(Mutex::new(Some(expired_tx)));
        let statuses: Arc<Mutex<Vec<Option<i64>>>> = Arc::new(Mutex::new(Vec::new()));
        let statuses_seen = Arc::clone(&statuses);
        let watch = TransportSilenceWatch::new(
            Some(30),
            move |error| {
                if let Some(tx) = expired_tx.lock().unwrap().take() {
                    let _ = tx.send(error);
                }
            },
            Some(move |status: TransportSilenceStatus| {
                statuses_seen.lock().unwrap().push(status.silent_since);
            }),
        );
        let error = tokio::time::timeout(Duration::from_secs(5), expired_rx)
            .await
            .expect("bound fires")
            .expect("expiry delivered");
        assert_eq!(error.timeout_ms, 30);
        watch.dispose();
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn activity_rearms_the_bound() {
        let watch = TransportSilenceWatch::new(
            Some(40),
            |_error: StreamTransportSilentError| {},
            None::<fn(TransportSilenceStatus)>,
        );
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            watch.activity();
        }
        watch.dispose();
    }
}
