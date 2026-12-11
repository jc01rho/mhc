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
    let handler_ctx = ctx.clone();
    let handler_monitor = monitor.clone();
    let unsubscribe = ctx
        .ui
        .on_idle_escape(Arc::new(move || {
            let parked_monitor = match handler_monitor.lock() {
                Ok(monitor) => monitor.scheduled_continuation() == Some(GoalWaitKind::Monitor),
                Err(error) => {
                    error.into_inner().scheduled_continuation() == Some(GoalWaitKind::Monitor)
                }
            };
            if !parked_monitor || !handler_ctx.is_idle() {
                return false;
            }
            {
                let mut guard = match handler_monitor.lock() {
                    Ok(guard) => guard,
                    Err(error) => error.into_inner(),
                };
                guard.cancel_wait();
            }
            let abort_ctx = handler_ctx.clone();
            let notify_ctx = handler_ctx.clone();
            let on_user_abort = on_user_abort.clone();
            tokio::spawn(async move {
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
            true
        }))
        .ok()?;
    Some(unsubscribe?)
}

#[cfg(test)]
#[path = "wait_interrupt_tests.rs"]
mod tests;
