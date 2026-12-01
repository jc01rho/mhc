//! Session-wide pace of line-only monitor wakes (senpi#7682, senpi#7685). The first `wake_budget`
//! wakes since the last tool call or user input go at the base rate; each later one waits twice the
//! previous gap, up to the pace of a persistent watch (one wake per `HOUR / wakes_per_hour`). A busy
//! watch is paced, never muted: a text-only reply to a wake is how a model waits, so the streak
//! slows wakes down and never stops them. A quiet spell longer than twice the current gap ends the
//! streak. This is separate from the per-monitor token bucket in `monitor_wake_pacing`.
use crate::settings::MonitorDeliverySettings;

const HOUR_MS: f64 = 3_600_000.0;
const MAX_DOUBLINGS: f64 = 32.0;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WakeStreak {
    count: usize,
    last_wake_at: Option<f64>,
}

impl WakeStreak {
    /// Earliest time the next line-only wake may go; `None` while the streak is under budget.
    pub fn next_line_wake_at(
        &mut self,
        now: f64,
        settings: &MonitorDeliverySettings,
    ) -> Option<f64> {
        let last = self.last_wake_at?;
        if now - last > 2.0 * gap_after(self.count, settings) {
            self.count = 0;
        }
        if (self.count as f64) < settings.wake_budget {
            return None;
        }
        Some(last + gap_after(self.count, settings))
    }

    /// The paced gap that follows a line-only wake sent now; `None` while it is the base rate.
    pub fn paced_gap_after_next_wake(&self, settings: &MonitorDeliverySettings) -> Option<f64> {
        let count = self.count + 1;
        if (count as f64) < settings.wake_budget {
            None
        } else {
            Some(gap_after(count, settings))
        }
    }

    /// A completion ends the streak; any other wake extends it.
    pub fn record(&mut self, now: f64, completion: bool) {
        self.last_wake_at = Some(now);
        self.count = if completion { 0 } else { self.count + 1 };
    }

    pub fn reset(&mut self) {
        self.count = 0;
    }

    /// Wakes in the current streak.
    pub fn count(&self) -> usize {
        self.count
    }
}

fn gap_after(count: usize, settings: &MonitorDeliverySettings) -> f64 {
    let count = count as f64;
    if count < settings.wake_budget {
        return settings.rate_limit_ms;
    }
    let ceiling = settings
        .rate_limit_ms
        .max((HOUR_MS / settings.wakes_per_hour).ceil());
    let doublings = (count - settings.wake_budget + 1.0).min(MAX_DOUBLINGS);
    ceiling.min(settings.rate_limit_ms * 2f64.powf(doublings))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Base rate 5 s, budget 3, ceiling 3_600_000 / 12 = 300 s.
    fn settings() -> MonitorDeliverySettings {
        let mut settings = crate::settings::TERMINAL_SETTINGS_DEFAULTS.monitor;
        settings.rate_limit_ms = 5000.0;
        settings.wake_budget = 3.0;
        settings.wakes_per_hour = 12.0;
        settings
    }

    /// Records `count` line-only wakes one base gap apart, starting at 0; returns the last time.
    fn streak_of(count: usize) -> (WakeStreak, f64) {
        let mut streak = WakeStreak::default();
        let mut now = 0.0;
        for index in 0..count {
            now = index as f64 * 5000.0;
            streak.record(now, false);
        }
        (streak, now)
    }

    #[test]
    fn a_fresh_streak_is_not_paced() {
        let settings = settings();
        let mut streak = WakeStreak::default();
        assert_eq!(streak.next_line_wake_at(0.0, &settings), None);
        assert_eq!(streak.paced_gap_after_next_wake(&settings), None);
    }

    #[test]
    fn under_budget_goes_at_the_base_rate() {
        let settings = settings();
        let (mut streak, last) = streak_of(2);
        assert_eq!(streak.next_line_wake_at(last + 1.0, &settings), None);
        assert_eq!(streak.count(), 2);
    }

    /// The wake that reaches the budget is the first to announce a paced gap: twice the base rate.
    #[test]
    fn the_wake_reaching_the_budget_announces_the_first_paced_gap() {
        let settings = settings();
        let (streak, _) = streak_of(1);
        assert_eq!(streak.paced_gap_after_next_wake(&settings), None);
        let (streak, _) = streak_of(2);
        assert_eq!(streak.paced_gap_after_next_wake(&settings), Some(10_000.0));
    }

    #[test]
    fn at_budget_the_next_line_wake_waits_twice_the_base_rate() {
        let settings = settings();
        let (mut streak, last) = streak_of(3);
        assert_eq!(
            streak.next_line_wake_at(last + 1.0, &settings),
            Some(last + 10_000.0)
        );
    }

    #[test]
    fn each_later_wake_doubles_the_gap() {
        let settings = settings();
        let mut streak = WakeStreak::default();
        let mut now = 0.0;
        for _ in 0..3 {
            streak.record(now, false);
            now += 5000.0;
        }
        now -= 5000.0;
        let mut gaps = vec![];
        for _ in 0..3 {
            let at = streak
                .next_line_wake_at(now, &settings)
                .expect("the streak is over budget");
            gaps.push(at - now);
            now = at;
            streak.record(now, false);
        }
        assert_eq!(gaps, [10_000.0, 20_000.0, 40_000.0]);
    }

    #[test]
    fn the_gap_is_capped_at_the_persistent_watch_pace() {
        let settings = settings();
        let mut streak = WakeStreak::default();
        let mut now = 0.0;
        streak.record(now, false);
        for _ in 0..40 {
            if let Some(at) = streak.next_line_wake_at(now, &settings) {
                now = at;
            } else {
                now += 5000.0;
            }
            streak.record(now, false);
        }
        assert_eq!(streak.count(), 41);
        assert_eq!(
            streak.next_line_wake_at(now, &settings),
            Some(now + 300_000.0)
        );
        assert_eq!(streak.paced_gap_after_next_wake(&settings), Some(300_000.0));
    }

    /// The ceiling never drops below the base rate, even when the hourly pace is faster.
    #[test]
    fn the_ceiling_never_undercuts_the_base_rate() {
        let mut settings = settings();
        settings.wakes_per_hour = 3600.0;
        let (streak, _) = streak_of(5);
        assert_eq!(streak.paced_gap_after_next_wake(&settings), Some(5000.0));
    }

    #[test]
    fn a_quiet_spell_longer_than_twice_the_gap_ends_the_streak() {
        let settings = settings();
        let (mut streak, last) = streak_of(3);
        assert_eq!(
            streak.next_line_wake_at(last + 20_000.0, &settings),
            Some(last + 10_000.0),
            "exactly twice the gap still counts as the streak"
        );
        assert_eq!(streak.next_line_wake_at(last + 20_001.0, &settings), None);
        assert_eq!(streak.count(), 0);
    }

    #[test]
    fn a_completion_ends_the_streak() {
        let settings = settings();
        let (mut streak, last) = streak_of(4);
        streak.record(last + 1.0, true);
        assert_eq!(streak.count(), 0);
        assert_eq!(streak.next_line_wake_at(last + 2.0, &settings), None);
        assert_eq!(streak.paced_gap_after_next_wake(&settings), None);
    }

    #[test]
    fn activity_resets_the_streak_to_the_base_rate() {
        let settings = settings();
        let (mut streak, last) = streak_of(4);
        streak.reset();
        assert_eq!(streak.next_line_wake_at(last + 1.0, &settings), None);
    }
}
