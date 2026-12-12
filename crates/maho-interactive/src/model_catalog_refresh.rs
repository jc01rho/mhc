//! Port of model-catalog-refresh.ts.
//!
//! Share concurrent interactive all-catalog refreshes while keeping each caller's cancellation
//! independent. senpi keys the in-flight refresh by runtime identity through a `WeakMap`; Rust has
//! no weak identity map over an arbitrary runtime value, so callers pass a stable `runtime_key`
//! (for example a pointer address or an explicit registry id) and a `start` closure that runs the
//! actual `modelRuntime.refresh({ signal })` for that runtime.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use maho_ai::models::ModelsRefreshResult;
use maho_ai::utils::abort::{AbortController, AbortReason, AbortSignal, race_with_abort_signal};

/// One in-flight refresh shared by every waiter on the same runtime.
struct ActiveRefresh {
    controller: AbortController,
    result: tokio::sync::watch::Sender<Option<ModelsRefreshResult>>,
    receiver: tokio::sync::watch::Receiver<Option<ModelsRefreshResult>>,
    waiters: AtomicUsize,
    /// Identity token: an entry is only removed/aborted while it is still the live one.
    token: u64,
}

impl ActiveRefresh {
    fn new(token: u64) -> Self {
        let (result, receiver) = tokio::sync::watch::channel(None);
        Self {
            controller: AbortController::new(),
            result,
            receiver,
            waiters: AtomicUsize::new(1),
            token,
        }
    }

    async fn stored(&self) -> ModelsRefreshResult {
        let mut receiver = self.receiver.clone();
        if let Some(value) = receiver.borrow().clone() {
            return value;
        }
        let _ = receiver.wait_for(Option::is_some).await;
        receiver.borrow().clone().unwrap_or_default()
    }
}

/// Coordinates refresh deduplication per runtime key.
#[derive(Default)]
pub struct ModelCatalogRefreshCoordinator {
    active: Mutex<HashMap<u64, Arc<ActiveRefresh>>>,
    next_token: AtomicU64,
    /// Bumped on every waiter-count change so tests can await a count deterministically
    /// instead of polling (LOW 6).
    waiters_watch: tokio::sync::watch::Sender<u64>,
}

impl ModelCatalogRefreshCoordinator {
    pub fn new() -> Self {
        let (waiters_watch, _) = tokio::sync::watch::channel(0);
        Self {
            active: Mutex::new(HashMap::new()),
            next_token: AtomicU64::new(0),
            waiters_watch,
        }
    }

    fn bump_waiters(&self) {
        self.waiters_watch
            .send_modify(|count| *count = count.wrapping_add(1));
    }

    /// Await until `runtime_key` has at least `count` live waiters (deterministic signal,
    /// LOW 6): resolves on the watch bump that reaches the count.
    pub async fn wait_for_waiters(&self, runtime_key: u64, count: usize) {
        let mut receiver = self.waiters_watch.subscribe();
        loop {
            if self.active_waiters(runtime_key) >= count {
                return;
            }
            let _ = receiver.changed().await;
        }
    }

    /// Number of live waiters sharing the refresh for `runtime_key` (0 when idle).
    pub fn active_waiters(&self, runtime_key: u64) -> usize {
        self.lock()
            .get(&runtime_key)
            .map_or(0, |active| active.waiters.load(Ordering::SeqCst))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<u64, Arc<ActiveRefresh>>> {
        self.active
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// senpi's `refresh`: the first caller on a runtime starts the operation, later callers join it,
    /// and the shared operation is aborted once the last waiter has gone.
    ///
    /// senpi starts the operation eagerly and races it against the shared controller, so a caller
    /// that cancels never blocks on the shared operation: it leaves the waiters set immediately
    /// while the operation keeps running for the remaining waiters. The port keeps that shape by
    /// driving the shared operation in its own task on the current runtime.
    pub async fn refresh<F, Fut>(
        self: &Arc<Self>,
        runtime_key: u64,
        signal: &AbortSignal,
        start: F,
    ) -> Result<ModelsRefreshResult, AbortReason>
    where
        F: FnOnce(AbortSignal) -> Fut + Send + 'static,
        Fut: Future<Output = ModelsRefreshResult> + Send + 'static,
    {
        signal.throw_if_aborted()?;
        let (active, leader) = self.acquire(runtime_key);
        if leader {
            let shared = active.controller.signal();
            let coordinator = Arc::clone(self);
            let operation = start(shared.clone());
            let active_for_task = Arc::clone(&active);
            tokio::spawn(async move {
                let outcome = race_with_abort_signal(operation, &shared)
                    .await
                    .unwrap_or_else(|_| ModelsRefreshResult {
                        aborted: true,
                        errors: Default::default(),
                    });
                active_for_task.result.send_replace(Some(outcome));
                coordinator.release(runtime_key, &active_for_task);
            });
        }
        let result = race_with_abort_signal(active.stored(), signal).await;
        self.decrement_waiters(runtime_key, &active);
        result
    }

    fn acquire(&self, runtime_key: u64) -> (Arc<ActiveRefresh>, bool) {
        let mut active = self.lock();
        // Clone the `Arc` out first so the map guard can drop before the bump (E0505).
        if let Some(existing) = active.get(&runtime_key).cloned() {
            existing.waiters.fetch_add(1, Ordering::SeqCst);
            drop(active);
            self.bump_waiters();
            return (existing, false);
        }
        let created = Arc::new(ActiveRefresh::new(
            self.next_token.fetch_add(1, Ordering::SeqCst),
        ));
        active.insert(runtime_key, Arc::clone(&created));
        drop(active);
        self.bump_waiters();
        (created, true)
    }

    fn release(&self, runtime_key: u64, active: &Arc<ActiveRefresh>) {
        let mut map = self.lock();
        if map
            .get(&runtime_key)
            .is_some_and(|current| current.token == active.token)
        {
            map.remove(&runtime_key);
        }
    }

    fn decrement_waiters(&self, runtime_key: u64, active: &Arc<ActiveRefresh>) {
        self.bump_waiters();
        if active.waiters.fetch_sub(1, Ordering::SeqCst) == 1 {
            let map = self.lock();
            if map
                .get(&runtime_key)
                .is_some_and(|current| current.token == active.token)
            {
                active.controller.abort(None);
            }
        }
    }
}

fn offline_coordinator() -> &'static Arc<ModelCatalogRefreshCoordinator> {
    static COORDINATOR: OnceLock<Arc<ModelCatalogRefreshCoordinator>> = OnceLock::new();
    COORDINATOR.get_or_init(|| Arc::new(ModelCatalogRefreshCoordinator::new()))
}

fn network_coordinator() -> &'static Arc<ModelCatalogRefreshCoordinator> {
    static COORDINATOR: OnceLock<Arc<ModelCatalogRefreshCoordinator>> = OnceLock::new();
    COORDINATOR.get_or_init(|| Arc::new(ModelCatalogRefreshCoordinator::new()))
}

/// senpi's module-level `refreshModelCatalogs(modelRuntime, signal)`: runs under the runtime's
/// own network policy (offline for session runtimes, the startup path).
pub async fn refresh_model_catalogs<F, Fut>(
    runtime_key: u64,
    signal: &AbortSignal,
    start: F,
) -> Result<ModelsRefreshResult, AbortReason>
where
    F: FnOnce(AbortSignal) -> Fut + Send + 'static,
    Fut: Future<Output = ModelsRefreshResult> + Send + 'static,
{
    offline_coordinator()
        .refresh(runtime_key, signal, start)
        .await
}

/// A refresh the user explicitly asked for (opening `/model`, `/model <term>`, the scoped-model
/// picker): fetch provider catalogs over the network, unless OFFLINE is set. Without this, a
/// credentialed provider whose stored catalog is empty (for example Ollama with only an env key)
/// never lists a model (senpi#839). The explicit refresh never joins an in-flight offline
/// startup refresh (senpi#839 follow-up): the two coordinators key their waiters separately.
pub async fn refresh_model_catalogs_on_request<F, Fut>(
    runtime_key: u64,
    signal: &AbortSignal,
    env: &std::collections::HashMap<String, String>,
    start: F,
) -> Result<ModelsRefreshResult, AbortReason>
where
    F: FnOnce(AbortSignal) -> Fut + Send + 'static,
    Fut: Future<Output = ModelsRefreshResult> + Send + 'static,
{
    if maho_core::brand::env_value("OFFLINE", env).is_none() {
        network_coordinator()
            .refresh(runtime_key, signal, start)
            .await
    } else {
        offline_coordinator()
            .refresh(runtime_key, signal, start)
            .await
    }
}

/// Whether an explicit user-requested refresh may fetch over the network: yes unless
/// OFFLINE is set (senpi#839). Coordinator pool selection alone does not gate the fetch —
/// the refresh options must carry this too.
pub fn allow_network_for_request(env: &std::collections::HashMap<String, String>) -> bool {
    maho_core::brand::env_value("OFFLINE", env).is_none()
}

/// `describe_model_refresh_errors` over a refresh result's error map (insertion order kept).
pub fn describe_refresh_result_errors(
    result: &ModelsRefreshResult,
    reopen_command: &str,
) -> Option<String> {
    let entries: Vec<(String, maho_ai::models::ModelsError)> = result
        .errors
        .iter()
        .map(|(provider, error)| (provider.clone(), error.clone()))
        .collect();
    describe_model_refresh_errors(&entries, reopen_command)
}

fn strip_control_chars(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Name each provider that failed to refresh together with its last error, so the cause is
/// visible. `reopen_command` is the command that opens the picker showing the message, which is
/// how the user retries (senpi#839).
pub fn describe_model_refresh_errors(
    errors: &[(String, maho_ai::models::ModelsError)],
    reopen_command: &str,
) -> Option<String> {
    if errors.is_empty() {
        return None;
    }
    // Provider error text can be network-derived: strip control characters so ESC/newlines
    // in it cannot reach the terminal display.
    let lines: Vec<String> = errors
        .iter()
        .map(|(provider, error)| {
            format!(
                "{}: {}",
                strip_control_chars(provider),
                strip_control_chars(&error.message)
            )
        })
        .collect();
    let head = if errors.len() == 1 {
        format!("Could not refresh {}", lines[0])
    } else {
        format!(
            "Could not refresh {} model catalogs:\n{}",
            errors.len(),
            lines
                .iter()
                .map(|line| format!("  {line}"))
                .collect::<Vec<_>>()
                .join("\n")
        )
    };
    Some(format!(
        "{head}\nShowing cached models; reopen {reopen_command} to retry."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    /// A deterministic two-way gate: the test opens it, the refresh closes it.
    fn gate() -> (
        tokio::sync::watch::Sender<bool>,
        tokio::sync::watch::Receiver<bool>,
    ) {
        tokio::sync::watch::channel(false)
    }

    async fn opened(mut receiver: tokio::sync::watch::Receiver<bool>) {
        let _ = receiver.wait_for(|open| *open).await;
    }

    #[tokio::test]
    async fn concurrent_refreshes_share_one_operation() {
        let coordinator = Arc::new(ModelCatalogRefreshCoordinator::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = gate();
        let (release_tx, release_rx) = gate();
        let signal = AbortController::new().signal();

        let make = {
            let calls = Arc::clone(&calls);
            let started_tx = started_tx.clone();
            let release_rx = release_rx.clone();
            move |_shared: AbortSignal| {
                let calls = Arc::clone(&calls);
                let started_tx = started_tx.clone();
                let release_rx = release_rx.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started_tx.send_replace(true);
                    let _ = release_rx.clone().wait_for(|open| *open).await;
                    ModelsRefreshResult::default()
                }
            }
        };

        let first = {
            let coordinator = Arc::clone(&coordinator);
            let signal = signal.clone();
            let make = make.clone();
            tokio::spawn(async move { coordinator.refresh(7, &signal, make).await })
        };
        opened(started_rx).await;
        let second = {
            let coordinator = Arc::clone(&coordinator);
            let signal = signal.clone();
            let make = make.clone();
            tokio::spawn(async move { coordinator.refresh(7, &signal, make).await })
        };
        coordinator.wait_for_waiters(7, 2).await;
        release_tx.send_replace(true);

        assert!(first.await.expect("join").is_ok());
        assert!(second.await.expect("join").is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn aborting_the_last_waiter_aborts_the_shared_refresh() {
        let coordinator = Arc::new(ModelCatalogRefreshCoordinator::new());
        let (started_tx, started_rx) = gate();
        let (release_tx, release_rx) = gate();
        let controller = AbortController::new();
        let signal = controller.signal();
        let shared_signal = Arc::new(Mutex::new(None::<AbortSignal>));

        // The operation runs until the test releases it; it captures the shared signal so the
        // assertion below proves the coordinator aborted it.
        let caller = {
            let coordinator = Arc::clone(&coordinator);
            let signal = signal.clone();
            let shared_signal = Arc::clone(&shared_signal);
            tokio::spawn(async move {
                coordinator
                    .refresh(3, &signal, move |shared: AbortSignal| {
                        *shared_signal
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(shared);
                        let started_tx = started_tx.clone();
                        let release_rx = release_rx.clone();
                        async move {
                            started_tx.send_replace(true);
                            let _ = release_rx.clone().wait_for(|open| *open).await;
                            ModelsRefreshResult {
                                aborted: false,
                                errors: Default::default(),
                            }
                        }
                    })
                    .await
            })
        };
        opened(started_rx).await;

        // The only waiter cancels, so the zero-waiter branch aborts the shared operation.
        controller.abort(None);
        {
            let mut receiver = coordinator.waiters_watch.subscribe();
            while coordinator.active_waiters(3) != 0 {
                let _ = receiver.changed().await;
            }
        }
        assert_eq!(coordinator.active_waiters(3), 0);
        let shared = shared_signal
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .expect("the operation observed the shared signal");
        assert!(shared.aborted(), "the shared refresh signal is aborted");

        release_tx.send_replace(true);
        // The caller's own signal aborted, so it sees the abort reason, not the stored result.
        let result = caller.await.expect("join");
        assert_eq!(result.expect_err("caller cancelled").name, "AbortError");
    }

    #[tokio::test]
    async fn one_callers_abort_does_not_cancel_another() {
        let coordinator = Arc::new(ModelCatalogRefreshCoordinator::new());
        let (started_tx, started_rx) = gate();
        let (release_tx, release_rx) = gate();
        let keep = AbortController::new();
        let drop_me = AbortController::new();

        let make = {
            let started_tx = started_tx.clone();
            let release_rx = release_rx.clone();
            move |_shared: AbortSignal| {
                let started_tx = started_tx.clone();
                let release_rx = release_rx.clone();
                async move {
                    started_tx.send_replace(true);
                    let _ = release_rx.clone().wait_for(|open| *open).await;
                    ModelsRefreshResult::default()
                }
            }
        };

        let kept = {
            let coordinator = Arc::clone(&coordinator);
            let signal = keep.signal();
            let make = make.clone();
            tokio::spawn(async move { coordinator.refresh(9, &signal, make).await })
        };
        opened(started_rx).await;
        let dropped = {
            let coordinator = Arc::clone(&coordinator);
            let signal = drop_me.signal();
            let make = make.clone();
            tokio::spawn(async move { coordinator.refresh(9, &signal, make).await })
        };
        coordinator.wait_for_waiters(9, 2).await;
        drop_me.abort(None);
        assert_eq!(dropped.await.expect("join").unwrap_err().name, "AbortError");
        release_tx.send_replace(true);
        assert!(kept.await.expect("join").is_ok());
    }

    #[test]
    fn allow_network_for_request_is_false_only_when_offline_is_set() {
        // MEDIUM 2/3: explicit-refresh call sites pass this into
        // `ModelsRefreshOptions.allow_network`; inverting it would fetch under OFFLINE.
        let online: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        assert!(allow_network_for_request(&online));
        for name in ["MAHO_OFFLINE", "PI_OFFLINE", "SENPI_OFFLINE", "OMO_OFFLINE"] {
            let offline: std::collections::HashMap<String, String> =
                [(name.to_owned(), "1".to_owned())].into_iter().collect();
            assert!(!allow_network_for_request(&offline), "{name}");
        }
    }

    #[test]
    fn describe_names_each_failed_provider_with_its_error() {
        // senpi#839: one and two failures, reopen hint names the picker.
        let err = |msg: &str| {
            maho_ai::models::ModelsError::new(maho_ai::models::ModelsErrorCode::Provider, msg)
        };
        assert_eq!(describe_model_refresh_errors(&[], "/model"), None);
        let one = describe_model_refresh_errors(
            &[("ollama".to_owned(), err("401 Unauthorized"))],
            "/model",
        )
        .expect("one failure described");
        assert!(one.contains("ollama: 401 Unauthorized"), "{one}");
        assert!(one.ends_with("reopen /model to retry."), "{one}");
        let two = describe_model_refresh_errors(
            &[
                ("openai".to_owned(), err("timeout")),
                ("ollama".to_owned(), err("401 Unauthorized")),
            ],
            "/scoped-models",
        )
        .expect("two failures described");
        assert!(two.contains("openai: timeout"), "{two}");
        assert!(two.contains("ollama: 401 Unauthorized"), "{two}");
        assert!(two.ends_with("reopen /scoped-models to retry."), "{two}");

        // Control characters (ESC, newline) in provider/error text are stripped.
        let dirty = describe_model_refresh_errors(
            &[(
                "o\u{1b}[31mllama".to_owned(),
                err("401\nUnauthorized\u{1b}[0m"),
            )],
            "/model",
        )
        .expect("dirty failure described");
        assert!(!dirty.contains('\u{1b}'), "{dirty:?}");
        assert_eq!(dirty.matches('\n').count(), 1, "{dirty:?}");
        // Only the ESC bytes are control characters; "[31m" is printable and stays.
        assert!(dirty.contains("o[31mllama: 401Unauthorized"), "{dirty}");
    }

    #[tokio::test]
    async fn an_explicit_refresh_does_not_join_an_inflight_offline_refresh() {
        // senpi#839 follow-up exercised through `refresh_model_catalogs_on_request`: the
        // startup (offline) refresh runs on the offline pool; an explicit request with no
        // OFFLINE env must start its own operation on the network pool, not join it.
        // Unique runtime keys keep the global pools test-isolated.
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = gate();
        let (release_tx, release_rx) = gate();
        let signal = AbortController::new().signal();
        let make = {
            let calls = Arc::clone(&calls);
            let started_tx = started_tx.clone();
            let release_rx = release_rx.clone();
            move |_shared: AbortSignal| {
                let calls = Arc::clone(&calls);
                let started_tx = started_tx.clone();
                let release_rx = release_rx.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started_tx.send_replace(true);
                    let _ = release_rx.clone().wait_for(|open| *open).await;
                    ModelsRefreshResult::default()
                }
            }
        };

        let key = 910_001_u64;
        let first = {
            let signal = signal.clone();
            let make = make.clone();
            tokio::spawn(async move { refresh_model_catalogs(key, &signal, make).await })
        };
        opened(started_rx).await;

        let online_env: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        let second = {
            let signal = signal.clone();
            let make = make.clone();
            tokio::spawn(async move {
                refresh_model_catalogs_on_request(key, &signal, &online_env, make).await
            })
        };
        // The explicit request joined nothing: it is the network pool's sole waiter now.
        network_coordinator().wait_for_waiters(key, 1).await;
        assert_eq!(network_coordinator().active_waiters(key), 1);
        assert_eq!(offline_coordinator().active_waiters(key), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        release_tx.send_replace(true);
        assert!(first.await.expect("join").is_ok());
        assert!(second.await.expect("join").is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn an_offline_request_joins_the_offline_pool() {
        // With OFFLINE set, an explicit request routes to the offline pool and joins the
        // in-flight startup refresh there (one shared operation).
        let calls = Arc::new(AtomicUsize::new(0));
        let (started_tx, started_rx) = gate();
        let (release_tx, release_rx) = gate();
        let signal = AbortController::new().signal();
        let make = {
            let calls = Arc::clone(&calls);
            let started_tx = started_tx.clone();
            let release_rx = release_rx.clone();
            move |_shared: AbortSignal| {
                let calls = Arc::clone(&calls);
                let started_tx = started_tx.clone();
                let release_rx = release_rx.clone();
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    started_tx.send_replace(true);
                    let _ = release_rx.clone().wait_for(|open| *open).await;
                    ModelsRefreshResult::default()
                }
            }
        };

        let key = 910_002_u64;
        let first = {
            let signal = signal.clone();
            let make = make.clone();
            tokio::spawn(async move { refresh_model_catalogs(key, &signal, make).await })
        };
        opened(started_rx).await;

        let offline_env: std::collections::HashMap<String, String> =
            [("MAHO_OFFLINE".to_owned(), "1".to_owned())]
                .into_iter()
                .collect();
        let second = {
            let signal = signal.clone();
            let make = make.clone();
            tokio::spawn(async move {
                refresh_model_catalogs_on_request(key, &signal, &offline_env, make).await
            })
        };
        offline_coordinator().wait_for_waiters(key, 2).await;
        assert_eq!(offline_coordinator().active_waiters(key), 2);
        assert_eq!(network_coordinator().active_waiters(key), 0);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        release_tx.send_replace(true);
        assert!(first.await.expect("join").is_ok());
        assert!(second.await.expect("join").is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn an_aborted_caller_never_starts_an_operation() {
        let coordinator = Arc::new(ModelCatalogRefreshCoordinator::new());
        let controller = AbortController::new();
        controller.abort(None);
        let calls = Arc::new(AtomicUsize::new(0));
        let observed = Arc::clone(&calls);
        let result = coordinator
            .refresh(11, &controller.signal(), move |_shared: AbortSignal| {
                let observed = Arc::clone(&observed);
                async move {
                    observed.fetch_add(1, Ordering::SeqCst);
                    ModelsRefreshResult::default()
                }
            })
            .await;
        assert_eq!(result.unwrap_err().name, "AbortError");
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
