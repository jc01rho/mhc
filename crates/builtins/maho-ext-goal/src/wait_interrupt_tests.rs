//! senpi#4050: idle-Escape priority for parked goal waits.

use std::sync::{Arc, Mutex};

#[tokio::test]
async fn idle_escape_cancels_a_parked_monitor_wait_without_a_turn() {
    let dir = tempfile::tempdir().unwrap();
    let reference = crate::types::GoalStoreRef {
        base_dir: dir.path().into(),
        thread_id: "s".into(),
    };
    let stored = reference.clone();
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let reading = clock.clone();
    let runtime = Arc::new(crate::runtime::GoalRuntime::new(
        Arc::new(move |_| stored.clone()),
        Arc::new(move || reading.load(std::sync::atomic::Ordering::SeqCst) as f64),
    ));
    runtime.set_owner();
    let goal = crate::store::create_goal(&reference, "Wait for the monitored work", None, 0)
        .await
        .unwrap();
    let ui = Arc::new(crate::test_context::Ui::default());
    let mut context = crate::test_context::context();
    context.ui = ui.clone();
    // The actions hold a weak session: keep it alive for the whole test, or every ctx read is stale.
    let _session = crate::test_context::bind_session(&mut context);
    // SessionStart registers the idle-Escape handler (senpi goal/index.ts session_start).
    runtime
        .event(
            &maho_ext_api::ExtensionEvent::SessionStart(maho_ext_api::SessionStartEvent {
                sizes_only: false,
                reason: maho_ext_api::SessionReason::Startup,
                initial_model_provenance: None,
                previous_session_file: None,
                attended: None,
            }),
            &context,
        )
        .await
        .unwrap();
    assert_eq!(ui.idle_handlers.lock().unwrap().len(), 1);
    // Park a monitor wait.
    {
        let mut monitor = runtime.monitor.lock().unwrap();
        crate::test_context::arm_monitor_wait(&mut monitor, &goal.id, 0.0);
        assert_eq!(
            monitor.scheduled_continuation(),
            Some(crate::wait_progress::GoalWaitKind::Monitor)
        );
    }
    // Untouched goal stays active until Escape.
    assert_eq!(
        crate::store::read_goal(&reference).unwrap().unwrap().status,
        crate::types::GoalStatus::Active
    );

    assert!(crate::test_context::press_idle_escape(&ui));

    // The wait is cancelled synchronously; the abort transition runs on a spawned task.
    {
        let monitor = runtime.monitor.lock().unwrap();
        assert_eq!(monitor.scheduled_continuation(), None);
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), ui.noticed.notified())
        .await
        .expect("the abort transition reports its outcome");
    let stopped = crate::store::read_goal(&reference).unwrap().unwrap();
    assert_eq!(stopped.status, crate::types::GoalStatus::Blocked);
}

#[tokio::test]
async fn idle_escape_leaves_a_user_grace_wait_to_its_own_controls() {
    let ui = Arc::new(crate::test_context::Ui::default());
    let mut context = crate::test_context::context();
    context.ui = ui.clone();
    // The actions hold a weak session: keep it alive for the whole test, or every ctx read is stale.
    let _session = crate::test_context::bind_session(&mut context);
    let monitor = Arc::new(Mutex::new(
        crate::monitor_continuation::MonitorAwareGoalContinuation::default(),
    ));
    let unsubscribe = crate::wait_interrupt::register_goal_wait_interrupt(
        context,
        monitor.clone(),
        Arc::new(|_| Box::pin(async { Ok(()) })),
    )
    .expect("registered");
    {
        let mut guard = monitor.lock().unwrap();
        guard.arm_timer(
            crate::wait_progress::GoalWaitKind::UserGrace,
            10_000.0,
            10_000.0,
            false,
            0.0,
        );
    }
    assert!(!crate::test_context::press_idle_escape(&ui));
    assert_eq!(
        monitor.lock().unwrap().scheduled_continuation(),
        Some(crate::wait_progress::GoalWaitKind::UserGrace)
    );
    unsubscribe();
}

#[tokio::test]
async fn idle_escape_is_unavailable_without_the_host_capability() {
    // A UI without actions/on_idle_escape (the test Ui has it; a bare context without
    // registration must simply not consume): a fresh context with no handler consumes nothing.
    let ui = Arc::new(crate::test_context::Ui::default());
    assert!(!crate::test_context::press_idle_escape(&ui));
}

#[test]
fn a_clean_turn_discards_an_obsolete_provider_retry_wait() {
    let mut monitor = crate::monitor_continuation::MonitorAwareGoalContinuation::default();
    crate::test_context::arm_monitor_wait(&mut monitor, "g", 0.0);
    // A declined provider retry replaced the monitor wait.
    monitor.cancel_wait();
    monitor.arm_timer(
        crate::wait_progress::GoalWaitKind::ProviderRetry,
        15_000.0,
        15_000.0,
        false,
        0.0,
    );
    assert_eq!(
        monitor.scheduled_continuation(),
        Some(crate::wait_progress::GoalWaitKind::ProviderRetry)
    );
    monitor.discard_obsolete_non_monitor_wait();
    assert_eq!(monitor.scheduled_continuation(), None);
    // A monitor wait survives the discard.
    crate::test_context::arm_monitor_wait(&mut monitor, "g", 0.0);
    monitor.discard_obsolete_non_monitor_wait();
    assert_eq!(
        monitor.scheduled_continuation(),
        Some(crate::wait_progress::GoalWaitKind::Monitor)
    );
}
