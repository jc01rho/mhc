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
}
impl State {
    fn draw(&mut self, hide_cursor: bool) {
        // Epoch-anchored phase (omo f4f14bb344): every surface repaints on the
        // same 90ms boundaries, so the glyph is a function of wall time, not
        // of how many ticks this indicator has seen. The monotonic `Instant`
        // schedule still governs when frames fire, so a wall-clock step
        // cannot shorten or extend the window (omo f892a2ae05).
        // Custom frame sets keep their counter sequence; the shared braille
        // set (10 frames) takes the epoch phase so surfaces align.
        let frame = if self.options.frames.len() == SHARED_FRAMES.len() {
            let phase = shared_spinner_phase(wall_now_ms());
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
                self.draw(false);
            } else {
                self.grace_elapsed = true;
                if !self.drawn {
                    self.draw(true);
                }
            }
            self.next = Some(next + Duration::from_millis(self.options.interval_ms.max(1)));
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
            state.draw(true);
            state.next = Some(Instant::now() + Duration::from_millis(state.options.grace_ms));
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
            // Shared-boundary scheduling (omo f4f14bb344): after the grace
            // window the next repaint lands on the next 90ms epoch boundary
            // like every other spinner surface; the wait itself rides the
            // monotonic Instant, so wall-clock steps cannot extend it.
            let delay = if state.grace_elapsed {
                delay_to_next_shared_frame(wall_now_ms()).max(1)
            } else {
                state.options.grace_ms
            };
            state.next = Some(Instant::now() + Duration::from_millis(delay));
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
