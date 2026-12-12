//! Where an ensure's time went (senpi `rpc/host-startup-timeline.ts`, senpi#7818): the start's phases as they
//! completed, and the ensure command's own steps around them. A slow start is otherwise one opaque number, and the
//! files a generation writes are gone once the next start of the same endpoint replaces them.
//!
//! ADAPTATION: senpi's coordinated start reports each phase through its startup-event pipe. This host's start has no
//! phase protocol, so a generation this process started reports the one phase senpi records for an uncoordinated
//! launch, `public_verified`, when its public socket answered.
use serde::Serialize;
use serde_json::{Map, Value};
use std::future::Future;

/// A step of the ensure command that took at least this long is named on stderr as it finishes.
pub const SLOW_STARTUP_STEP_MS: u64 = 1_000;

/// The phase an uncoordinated start completes: its public socket answered as the generation it started.
pub const PUBLIC_VERIFIED: &str = "public_verified";

/// One completed phase and when, in ms after the spawn.
#[derive(Debug, Clone, PartialEq)]
pub struct StartupMark {
    pub phase: &'static str,
    pub at_ms: f64,
}

/// A completed phase as the ensure answer reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StartupPhaseSpan {
    pub phase: &'static str,
    /// When the phase completed, in ms after the spawn.
    pub at_ms: u64,
    /// How long the phase took: from the previous phase's completion (or the spawn) to its own.
    pub took_ms: u64,
}

pub fn startup_phase_spans(timeline: &[StartupMark]) -> Vec<StartupPhaseSpan> {
    let mut previous = 0.0;
    timeline
        .iter()
        .map(|mark| {
            let span = StartupPhaseSpan {
                phase: mark.phase,
                at_ms: mark.at_ms.round() as u64,
                took_ms: (mark.at_ms - previous).round() as u64,
            };
            previous = mark.at_ms;
            span
        })
        .collect()
}

/// The stderr line for one completed phase, written as it completes: an ensure its caller ends still said how far
/// it got.
pub fn startup_mark_line(mark: &StartupMark) -> String {
    format!(
        "senpi host ensure: startup phase {} done at {} ms",
        mark.phase,
        mark.at_ms.round() as u64
    )
}

fn startup_step_line(name: &str, ms: u64) -> String {
    format!("senpi host ensure: step {name} took {ms} ms")
}

/// Times the ensure command's own steps. `write` is told of a step at or over [`SLOW_STARTUP_STEP_MS`] the moment it
/// finishes; `now` is a millisecond clock.
pub struct StepTimer<N, W> {
    steps: Map<String, Value>,
    now: N,
    write: W,
}

impl<N: Fn() -> f64, W: FnMut(&str)> StepTimer<N, W> {
    pub fn new(now: N, write: W) -> Self {
        Self {
            steps: Map::new(),
            now,
            write,
        }
    }

    /// Runs one step and records how long it took, whatever it answered.
    pub async fn step<T>(&mut self, name: &str, run: impl Future<Output = T>) -> T {
        let started_at = (self.now)();
        let answer = run.await;
        let ms = ((self.now)() - started_at).round().max(0.0) as u64;
        self.steps.insert(name.to_owned(), ms.into());
        if ms >= SLOW_STARTUP_STEP_MS {
            (self.write)(&startup_step_line(name, ms));
        }
        answer
    }

    /// Every step so far, in the order it ran.
    pub fn steps_ms(&self) -> Value {
        Value::Object(self.steps.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    // senpi#7818: each completed phase carries its time since spawn, and the span names the phase a long wait went into.
    #[test]
    fn spans_record_each_phase_with_its_time_since_spawn() {
        let phases = [
            "supervisor_bootstrap",
            "supervisor_setup",
            "host_bootstrap",
            "host_runtime",
            "public_verified",
        ];
        let completions = [300.0, 500.0, 900.0, 20_900.0, 21_400.0];
        let timeline: Vec<StartupMark> = phases
            .iter()
            .zip(completions)
            .map(|(phase, at_ms)| StartupMark { phase, at_ms })
            .collect();

        let spans = startup_phase_spans(&timeline);

        assert_eq!(
            spans[3],
            StartupPhaseSpan {
                phase: "host_runtime",
                at_ms: 20_900,
                took_ms: 20_000
            }
        );
        assert_eq!(
            spans[0],
            StartupPhaseSpan {
                phase: "supervisor_bootstrap",
                at_ms: 300,
                took_ms: 300
            }
        );
        let slow: Vec<&str> = spans
            .iter()
            .filter(|span| span.took_ms >= SLOW_STARTUP_STEP_MS)
            .map(|span| span.phase)
            .collect();
        assert_eq!(slow, vec!["host_runtime"]);
    }

    // senpi#7818: the ensure's own steps are timed, a failing one included, in the order they ran.
    #[tokio::test]
    async fn steps_are_timed_a_failing_one_included() {
        let now = Cell::new(0.0);
        let mut timer = StepTimer::new(|| now.get(), |_: &str| {});
        timer
            .step("probe_after", async {
                now.set(10_000.0);
            })
            .await;
        let failed: Result<(), &str> = timer
            .step("unit", async {
                now.set(now.get() + (SLOW_STARTUP_STEP_MS - 1) as f64);
                Err("cgroup unreadable")
            })
            .await;
        assert!(failed.is_err());
        assert_eq!(
            timer.steps_ms(),
            serde_json::json!({"probe_after": 10_000, "unit": SLOW_STARTUP_STEP_MS - 1})
        );
    }

    // senpi#7898: a slow step is named the moment it finishes, before the next step starts; a fast one is not.
    #[tokio::test]
    async fn a_slow_step_is_named_the_moment_it_finishes() {
        let now = Cell::new(0.0);
        let written = std::cell::RefCell::new(Vec::<String>::new());
        let mut timer = StepTimer::new(
            || now.get(),
            |line: &str| written.borrow_mut().push(line.to_owned()),
        );
        timer
            .step("probe_before", async {
                now.set(now.get() + 5.0);
            })
            .await;
        timer
            .step("ensure", async {
                now.set(now.get() + 9_100.0);
            })
            .await;
        let lines = written.borrow().clone();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0], startup_step_line("ensure", 9_100));
    }
}
