//! senpi#4050 idle-Escape registration for a parked monitor wait.

use std::sync::Arc;

use maho_ext_api::{ExtensionContext, ExtensionMode, NotificationType, UiUnsubscribe};

use crate::monitor_continuation::MonitorAwareGoalContinuation;
use crate::stale_context::is_stale_extension_context_error;
use crate::wait_progress::GoalWaitKind;

/// Registers the idle-Escape handler for a parked monitor wait, or `None` outside the TUI
/// idle-editor surface.
pub fn register_goal_wait_interrupt(
    ctx: ExtensionContext,
    monitor: Arc<std::sync::Mutex<MonitorAwareGoalContinuation>>,
    on_user_abort: Arc<
        dyn Fn(ExtensionContext) -> maho_ext_api::ExtensionFuture<'static, ()> + Send + Sync,
    >,
) -> Option<UiUnsubscribe> {
    if ctx.mode != ExtensionMode::Tui || !ctx.has_ui {
        return None;
    }
    // Captured at registration (async context) so the sync handler never spawns
    // unguarded or panics off-runtime (gate M4).
    let runtime = tokio::runtime::Handle::try_current().ok();
    let handler_ctx = ctx.clone();
    let handler_monitor = monitor.clone();
    match ctx.ui.on_idle_escape(Arc::new(move || {
        if !handler_ctx.is_idle() {
            return false;
        }
        // Re-validate under the same lock acquisition that cancels (gate M5): a timer
        // firing between check and cancel must not let Escape cancel a replacement wait.
        {
            let mut guard = match handler_monitor.lock() {
                Ok(guard) => guard,
                Err(error) => error.into_inner(),
            };
            if guard.scheduled_continuation() != Some(GoalWaitKind::Monitor) {
                return false;
            }
            // Verify scheduling succeeds before consuming the wait (gate M4).
            let runtime = runtime
                .clone()
                .or_else(|| tokio::runtime::Handle::try_current().ok());
            let Some(runtime) = runtime else {
                return false;
            };
            guard.cancel_wait();
            let abort_ctx = handler_ctx.clone();
            let notify_ctx = handler_ctx.clone();
            let on_user_abort = on_user_abort.clone();
            runtime.spawn(async move {
                match on_user_abort(abort_ctx).await {
                    Ok(()) => notify_ctx.ui.notify(
                        "Goal continuation stopped. Run /goal resume to continue.",
                        NotificationType::Info,
                    ),
                    Err(error) => {
                        if is_stale_extension_context_error(&error) {
                            return;
                        }
                        notify_ctx.ui.notify(
                            &format!(
                                "Could not stop the goal: {}. Try /goal pause.",
                                error.message
                            ),
                            NotificationType::Error,
                        );
                    }
                }
            });
        }
        true
    })) {
        Ok(Some(unsubscribe)) => Some(unsubscribe),
        _ => None,
    }
}

#[cfg(test)]
#[path = "wait_interrupt_tests.rs"]
mod tests;
