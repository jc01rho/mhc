use maho_core::project_trust::AppMode;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{task::JoinHandle, time::Instant};
/// Shared braille profile (omo abb79507f4/#12901): 90ms frames from the
/// Unix-epoch origin. Duplicated locally because this file also builds in
/// the MIT profile without `maho-utils`; values must match
/// `utils::loading_spinner_frame` / `delay_to_next_loading_spinner_frame`.
pub const SHARED_SPINNER_FRAME_MS: u64 = 90;
const SHARED_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Index into the shared 10-frame cycle for `now_ms`; negative times wrap
/// (rem_euclid), matching `utils::loading_spinner_frame`.
fn shared_spinner_phase(now_ms: i64) -> usize {
    let frame = i64::try_from(SHARED_SPINNER_FRAME_MS).unwrap_or(90);
    now_ms
        .div_euclid(frame)
        .rem_euclid(SHARED_FRAMES.len() as i64) as usize
}

pub fn shared_spinner_frame(now_ms: i64) -> &'static str {
    SHARED_FRAMES[shared_spinner_phase(now_ms)]
}

pub fn delay_to_next_shared_frame(now_ms: i64) -> u64 {
    let frame = i64::try_from(SHARED_SPINNER_FRAME_MS).unwrap_or(90);
    let next = (now_ms.div_euclid(frame) + 1) * frame;
    u64::try_from(next - now_ms).unwrap_or(0)
}

fn wall_now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(0)
}

pub struct StartupLoadingIndicatorOptions {
    pub writer: Arc<dyn Fn(&str) + Send + Sync>,
    pub is_tty: bool,
    pub label: String,
    pub grace_ms: u64,
    pub interval_ms: u64,
    pub frames: Vec<String>,
    /// Test-only override for the wall offset captured at start. Production
    /// code leaves this `None` and reads the real clock once in `start()`.
    pub wall_origin_ms_override: Option<i64>,
}
impl StartupLoadingIndicatorOptions {
    pub fn new(writer: impl Fn(&str) + Send + Sync + 'static, is_tty: bool) -> Self {
        Self {
            writer: Arc::new(writer),
            is_tty,
            label: "Loading".to_owned(),
            grace_ms: 120,
            interval_ms: 90,
            frames: "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"
                .chars()
                .map(|frame| frame.to_string())
                .collect(),
            wall_origin_ms_override: None,
        }
    }
}
struct State {
    options: StartupLoadingIndicatorOptions,
    phase: Option<String>,
    frame: usize,
    drawn: bool,
    grace_elapsed: bool,
    started: bool,
    paused: bool,
    stopped: bool,
    next: Option<Instant>,
    /// Wall offset captured once at start: `wall_origin_ms` is the epoch
    /// millisecond reading paired with `monotonic_origin`. Every glyph and
    /// deadline derives from this pair, so a later wall-clock step moves
    /// neither (omo f892a2ae05).
    monotonic_origin: Option<Instant>,
    wall_origin_ms: i64,
}
impl State {
    /// Whether this indicator rides the shared 90ms epoch profile: the
    /// default braille frame set at the shared cadence. Any custom frame set
    /// or custom `interval_ms` keeps the counter sequence and the fixed
    /// interval schedule.
    fn rides_shared_profile(&self) -> bool {
        // Exact frame-set equality, not just length: a custom 10-glyph set
        // must keep its counter sequence instead of being epoch-snapped.
        self.options.interval_ms == SHARED_SPINNER_FRAME_MS
            && self.options.frames.len() == SHARED_FRAMES.len()
            && self
                .options
                .frames
                .iter()
                .zip(SHARED_FRAMES.iter())
                .all(|(frame, shared)| frame == shared)
    }
    /// Epoch millisecond position implied by a monotonic instant, via the
    /// offset captured at start. `None` before start / on a custom profile.
    fn estimated_wall_ms(&self, now: Instant) -> Option<i64> {
        if !self.rides_shared_profile() {
            return None;
        }
        let origin = self.monotonic_origin?;
        let elapsed = i64::try_from(now.duration_since(origin).as_millis()).unwrap_or(0);
        Some(self.wall_origin_ms + elapsed)
    }
    /// Deadline after `anchor` (the fired deadline, not the wake time): the
    /// next shared boundary on the shared profile, else the fixed interval.
    /// `advance()` recomputes `next` only through here, and `resume()` arms
    /// the very same deadline, so the test helper and the production loop
    /// cannot drift apart.
    fn next_deadline(&self, anchor: Instant) -> Instant {
        match self.estimated_wall_ms(anchor) {
            Some(wall_ms) => {
                anchor + Duration::from_millis(delay_to_next_shared_frame(wall_ms).max(1))
            }
            None => anchor + Duration::from_millis(self.options.interval_ms.max(1)),
        }
    }
    fn draw(&mut self, hide_cursor: bool) {
        self.draw_at(Instant::now(), hide_cursor);
    }
    fn draw_at(&mut self, now: Instant, hide_cursor: bool) {
        // Epoch-anchored phase (omo f4f14bb344): every surface repaints on the
        // same 90ms boundaries. The wall position comes from the offset
        // captured at start, never re-read, so a wall-clock step cannot
        // change the glyph either (omo f892a2ae05). Custom frame sets keep
        // their counter sequence.
        let frame = if self.rides_shared_profile() {
            let phase = self
                .estimated_wall_ms(now)
                .map_or(self.frame, shared_spinner_phase);
            self.options
                .frames
                .get(phase)
                .or_else(|| self.options.frames.get(self.frame))
                .map_or("", String::as_str)
        } else {
            self.options
                .frames
                .get(self.frame)
                .map_or("", String::as_str)
        };
        let phase = self
            .phase
            .as_deref()
            .filter(|phase| !phase.is_empty())
            .map_or(String::new(), |phase| format!(" {phase}"));
        (self.options.writer)(&format!(
            "{}\r\x1b[2K\x1b[2m{frame} {}…{phase}\x1b[0m",
            if hide_cursor { "\x1b[?25l" } else { "" },
            self.options.label
        ));
        self.drawn = true;
    }
    fn erase(&mut self) {
        if self.drawn {
            (self.options.writer)("\r\x1b[2K\x1b[?25h");
            self.drawn = false;
        }
    }
    fn advance(&mut self, now: Instant) {
        if self.paused || self.stopped {
            return;
        }
        while let Some(next) = self.next.filter(|next| *next <= now) {
            if self.grace_elapsed {
                self.frame = (self.frame + 1) % self.options.frames.len();
                self.draw_at(next, false);
            } else {
                self.grace_elapsed = true;
                if !self.drawn {
                    self.draw_at(next, true);
                }
            }
            self.next = Some(self.next_deadline(next));
        }
    }
}
pub struct StartupLoadingIndicator {
    state: Arc<Mutex<State>>,
    timer: Option<JoinHandle<()>>,
}
impl StartupLoadingIndicator {
    pub fn new(mut options: StartupLoadingIndicatorOptions) -> Self {
        if options.frames.is_empty() {
            options.frames = "⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏"
                .chars()
                .map(|frame| frame.to_string())
                .collect();
        }
        Self {
            state: Arc::new(Mutex::new(State {
                options,
                phase: None,
                frame: 0,
                drawn: false,
                grace_elapsed: false,
                started: false,
                paused: false,
                stopped: false,
                next: None,
                monotonic_origin: None,
                wall_origin_ms: 0,
            })),
            timer: None,
        }
    }
    pub fn running(&self) -> bool {
        let state = self.state.lock().expect("indicator state");
        state.started && !state.stopped
    }
    fn arm(&mut self) {
        let state = self.state.clone();
        self.timer = Some(tokio::spawn(async move {
            loop {
                let next = state.lock().expect("indicator state").next;
                let Some(next) = next else {
                    return;
                };
                tokio::time::sleep_until(next).await;
                state
                    .lock()
                    .expect("indicator state")
                    .advance(Instant::now());
            }
        }));
    }
    pub fn advance(&self, now: Instant) {
        self.state.lock().expect("indicator state").advance(now);
    }
    pub fn start(&mut self) {
        {
            let mut state = self.state.lock().expect("indicator state");
            if !state.options.is_tty || state.started || state.stopped {
                return;
            }
            state.started = true;
            let origin = Instant::now();
            state.monotonic_origin = Some(origin);
            state.wall_origin_ms = state
                .options
                .wall_origin_ms_override
                .unwrap_or_else(wall_now_ms);
            state.draw_at(origin, true);
            state.next = Some(origin + Duration::from_millis(state.options.grace_ms));
        }
        self.arm();
    }
    pub fn set_phase(&self, phase: Option<String>) {
        let mut state = self.state.lock().expect("indicator state");
        state.phase = phase;
        if state.drawn && !state.paused && !state.stopped {
            state.draw(false);
        }
    }
    pub fn pause(&mut self) {
        let mut state = self.state.lock().expect("indicator state");
        if !state.started || state.stopped || state.paused {
            return;
        }
        state.paused = true;
        state.next = None;
        state.erase();
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }
    pub fn resume(&mut self) {
        {
            let mut state = self.state.lock().expect("indicator state");
            if !state.started || state.stopped || !state.paused {
                return;
            }
            state.paused = false;
            state.draw(true);
            // Same deadline computation advance() uses: the next shared
            // boundary derived from the start offset (never the live wall
            // clock), or the fixed interval on a custom profile.
            let now = Instant::now();
            state.next = Some(if state.grace_elapsed {
                state.next_deadline(now)
            } else {
                now + Duration::from_millis(state.options.grace_ms)
            });
        }
        self.arm();
    }
    pub fn stop(&mut self) {
        let mut state = self.state.lock().expect("indicator state");
        if state.stopped {
            return;
        }
        state.stopped = true;
        state.next = None;
        state.erase();
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }
    pub async fn during_prompt<T>(&mut self, prompt: impl std::future::Future<Output = T>) -> T {
        self.pause();
        let result = prompt.await;
        self.resume();
        result
    }
    /// senpi `pauseIndicatorDuringPrompts`: another writer must not land inside the unterminated
    /// frame, so the frame is erased first and redrawn once the write finished.
    pub fn during_surface_write<T>(&mut self, write: impl FnOnce() -> T) -> T {
        self.pause();
        let result = write();
        self.resume();
        result
    }
}
impl Drop for StartupLoadingIndicator {
    fn drop(&mut self) {
        self.stop();
    }
}
pub fn should_show_startup_loading_indicator(
    mode: AppMode,
    stdout_is_tty: bool,
    help_requested: bool,
) -> bool {
    mode == AppMode::Interactive && stdout_is_tty && !help_requested
}
