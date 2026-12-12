//! Port of senpi `packages/coding-agent/src/modes/interactive/provider-wait-status.ts`.
//!
//! The working line while the active provider request receives no bytes (senpi#4608):
//! `waiting for provider · 23s silent`, counted up once a second from the `provider_wait`
//! session event until the event clears it. The host loop ticks it (`tick`); no timer task
//! is spawned here, matching the interactive mode's explicit-tick style.

/// Epoch-millisecond clock seam for tests; production uses the system clock.
pub type NowMs = fn() -> i64;

fn system_now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// The provider-wait working line (senpi#4608). `render(None)` asks the caller to restore its
/// own working line.
pub struct ProviderWaitStatus {
    silent_since: Option<i64>,
    last_rendered: Option<String>,
    disposed: bool,
}

impl ProviderWaitStatus {
    pub fn new() -> Self {
        Self {
            silent_since: None,
            last_rendered: None,
            disposed: false,
        }
    }

    /// The wait changed: `Some(silent_since)` shows/updates it, `None` clears it. A clear keeps the
    /// last rendered line, so the next tick hands the caller's own line back (`Some(None)`).
    pub fn update(&mut self, silent_since: Option<i64>) {
        self.silent_since = silent_since;
        self.disposed = false;
        if silent_since.is_some() {
            self.last_rendered = None;
        }
    }

    /// The current line to show, if the wait is active; recomputed on each tick so the count
    /// advances once a second. `None` means restore the caller's own working line.
    pub fn tick_line(&mut self, now_ms: i64) -> Option<Option<String>> {
        if self.disposed && self.silent_since.is_none() {
            return None;
        }
        match self.silent_since {
            Some(since) => {
                let seconds = ((now_ms - since) / 1000).max(0);
                let line = format!("waiting for provider · {seconds}s silent");
                if self.last_rendered.as_deref() == Some(line.as_str()) {
                    return None;
                }
                self.last_rendered = Some(line.clone());
                Some(Some(line))
            }
            None => {
                if self.last_rendered.is_some() {
                    self.last_rendered = None;
                    Some(None)
                } else {
                    None
                }
            }
        }
    }

    /// Convenience for tests and the host loop: the line for an explicit clock.
    pub fn tick_line_at(&mut self, now_ms: i64) -> Option<Option<String>> {
        self.tick_line(now_ms)
    }

    pub fn tick_line_now(&mut self) -> Option<Option<String>> {
        self.tick_line(system_now_ms())
    }

    pub fn dispose(&mut self) {
        self.silent_since = None;
        self.disposed = true;
        self.last_rendered = None;
    }

    pub fn is_active(&self) -> bool {
        self.silent_since.is_some() && !self.disposed
    }
}

impl Default for ProviderWaitStatus {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_the_silence_up_once_a_second_and_hands_the_line_back() {
        let mut status = ProviderWaitStatus::new();
        status.update(Some(1_000_000));
        assert_eq!(
            status.tick_line(1_015_000),
            Some(Some("waiting for provider · 15s silent".to_owned()))
        );
        assert_eq!(status.tick_line(1_015_500), None);
        assert_eq!(
            status.tick_line(1_016_000),
            Some(Some("waiting for provider · 16s silent".to_owned()))
        );
        assert_eq!(
            status.tick_line(1_017_000),
            Some(Some("waiting for provider · 17s silent".to_owned()))
        );
        status.update(None);
        assert_eq!(status.tick_line(1_018_000), Some(None));
        assert_eq!(status.tick_line(1_023_000), None);
    }

    #[test]
    fn stops_counting_when_disposed() {
        let mut status = ProviderWaitStatus::new();
        status.update(Some(5_000));
        assert_eq!(
            status.tick_line(5_000),
            Some(Some("waiting for provider · 0s silent".to_owned()))
        );
        status.dispose();
        assert_eq!(status.tick_line(10_000), None);
    }
}
