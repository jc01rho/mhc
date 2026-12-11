//! Port of senpi `modes/interactive/components/after-first-render.ts` (senpi#3499).
//!
//! Renders nothing and pends `effect` for the TUI loop to run once the first frame that
//! composed it has actually been written. The effect must not run from within `render`:
//! a spawned task can run during the synchronous render pass on another thread (or inline
//! with no runtime), marking the credential notices seen before they were painted. The
//! owner (the interactive mode) drains the pended effects after a successful frame
//! write and asks for a re-render when one of them queued a follow-up (a failed notice
//! record shown as a warning).
use maho_tui::tui::Component;
use std::sync::{Arc, Mutex};

/// One pended after-first-render effect.
pub type AfterFirstRenderEffect = Box<dyn FnOnce() + Send>;
/// The shared drain queue the loop owner runs after a frame was written.
pub type EffectQueue = Arc<Mutex<Vec<AfterFirstRenderEffect>>>;
/// Whether the credential-notice record ran, and the failures it returned (senpi#3499).
pub type NoticeOutcome = Arc<Mutex<(bool, Vec<String>)>>;
/// The pended notice effect's queue and its outcome cell, held by the interactive mode.
pub type PendingNoticeFailures = (EffectQueue, NoticeOutcome);

/// senpi `afterFirstRender`: a component whose first `render` pends `effect` for the loop
/// to run after that frame. Returns the component and the shared drain queue.
pub fn after_first_render(effect: AfterFirstRenderEffect) -> (AfterFirstRender, EffectQueue) {
    let queue: EffectQueue = Arc::new(Mutex::new(Vec::new()));
    (
        AfterFirstRender {
            pending: Some((effect, Arc::clone(&queue))),
        },
        queue,
    )
}

/// Run every pended after-first-render effect in order. Called by the TUI loop owner
/// after a frame was successfully written; effects must not run during `render`.
pub fn run_after_first_render_effects(queue: &EffectQueue) {
    let effects: Vec<AfterFirstRenderEffect> = std::mem::take(
        &mut *queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    );
    for effect in effects {
        effect();
    }
}

/// The `afterFirstRender` component.
pub struct AfterFirstRender {
    pending: Option<(AfterFirstRenderEffect, EffectQueue)>,
}

impl Component for AfterFirstRender {
    fn render(&mut self, _width: usize) -> Vec<String> {
        if let Some((effect, queue)) = self.pending.take() {
            queue
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(effect);
        }
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_effect_is_pended_by_render_and_runs_only_when_the_loop_drains_it() {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&calls);
        let (mut component, queue) = after_first_render(Box::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(component.render(80).is_empty());
        // Render only pends: the effect has not run yet.
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        run_after_first_render_effects(&queue);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        // A second render pends nothing more; draining again is a no-op.
        assert!(component.render(80).is_empty());
        run_after_first_render_effects(&queue);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
}
