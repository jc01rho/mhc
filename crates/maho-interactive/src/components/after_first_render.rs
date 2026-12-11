//! Port of senpi `modes/interactive/components/after-first-render.ts` (senpi#3499).
//!
//! Renders nothing and runs `effect` once, after the first frame that composed it. The TUI
//! writes a frame in the same synchronous pass that renders its components, so the effect
//! runs once that frame is out: the credential notices are seen only once a frame holding
//! them was written.
use maho_tui::tui::Component;

/// senpi `afterFirstRender`: a component whose first `render` schedules `effect` once.
pub fn after_first_render(effect: Box<dyn FnOnce() + Send>) -> AfterFirstRender {
    AfterFirstRender {
        pending: Some(effect),
    }
}

/// The `afterFirstRender` component.
pub struct AfterFirstRender {
    pending: Option<Box<dyn FnOnce() + Send>>,
}

impl Component for AfterFirstRender {
    fn render(&mut self, _width: usize) -> Vec<String> {
        if let Some(effect) = self.pending.take() {
            // The frame holding the notices is being composed right now; the effect runs
            // after this synchronous render pass returns (senpi's `queueMicrotask`).
            spawn_after_render(effect);
        }
        Vec::new()
    }
}

/// Run `effect` after the current synchronous render pass: on the current runtime's next
/// task turn when there is one, inline otherwise (unit tests without a runtime).
fn spawn_after_render(effect: Box<dyn FnOnce() + Send>) {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => {
            handle.spawn(async move {
                tokio::task::yield_now().await;
                effect();
            });
        }
        Err(_) => effect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_effect_runs_once_on_the_first_render_only() {
        let calls = std::sync::Arc::new(AtomicUsize::new(0));
        let seen = std::sync::Arc::clone(&calls);
        let mut component = after_first_render(Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(component.render(80).is_empty());
        // Outside a runtime the deferred effect ran inline during that first render.
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(component.render(80).is_empty());
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
