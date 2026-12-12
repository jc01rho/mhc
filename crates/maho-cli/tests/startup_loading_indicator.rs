use maho_cli::cli::startup_loading_indicator::*;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
fn fixture(tty: bool) -> (StartupLoadingIndicator, Arc<Mutex<Vec<String>>>) {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let output = writes.clone();
    let mut options = StartupLoadingIndicatorOptions::new(
        move |chunk| output.lock().expect("writes").push(chunk.to_owned()),
        tty,
    );
    options.frames = vec!["A".to_owned(), "B".to_owned(), "C".to_owned()];
    (StartupLoadingIndicator::new(options), writes)
}
#[tokio::test]
async fn first_frame_is_synchronous() {
    let (mut indicator, writes) = fixture(true);
    indicator.start();
    assert_eq!(writes.lock().unwrap().len(), 1);
    assert!(writes.lock().unwrap()[0].starts_with("\x1b[?25l\r\x1b[2K"));
}
#[tokio::test(start_paused = true)]
async fn stop_during_grace_restores_cursor() {
    let (mut indicator, writes) = fixture(true);
    indicator.start();
    indicator.advance(tokio::time::Instant::now() + Duration::from_millis(119));
    indicator.stop();
    assert_eq!(writes.lock().unwrap().len(), 2);
    assert!(writes.lock().unwrap()[1].ends_with("\x1b[?25h"));
}
#[tokio::test(start_paused = true)]
async fn grace_then_interval_advances_frames() {
    let (mut indicator, writes) = fixture(true);
    let now = tokio::time::Instant::now();
    indicator.start();
    indicator.advance(now + Duration::from_millis(300));
    assert_eq!(writes.lock().unwrap().len(), 3);
    assert!(writes.lock().unwrap()[1].contains('B'));
    assert!(writes.lock().unwrap()[2].contains('C'));
}
#[tokio::test]
async fn phase_updates_before_timer() {
    let (mut indicator, writes) = fixture(true);
    indicator.start();
    indicator.set_phase(Some("phase-value".to_owned()));
    assert_eq!(writes.lock().unwrap().len(), 2);
    assert!(writes.lock().unwrap()[1].contains("phase-value"));
}
#[tokio::test]
async fn pause_suppresses_animation_and_resume_redraws() {
    let (mut indicator, writes) = fixture(true);
    indicator.start();
    indicator.pause();
    indicator.advance(tokio::time::Instant::now() + Duration::from_secs(1));
    assert_eq!(writes.lock().unwrap().len(), 2);
    indicator.resume();
    assert_eq!(writes.lock().unwrap().len(), 3);
}
#[tokio::test]
async fn stop_is_idempotent() {
    let (mut indicator, writes) = fixture(true);
    indicator.start();
    indicator.stop();
    indicator.stop();
    assert_eq!(writes.lock().unwrap().len(), 2);
    assert!(!indicator.running());
}
#[tokio::test]
async fn stop_while_paused_emits_nothing() {
    let (mut indicator, writes) = fixture(true);
    indicator.start();
    indicator.pause();
    indicator.stop();
    assert_eq!(writes.lock().unwrap().len(), 2);
}
#[tokio::test]
async fn non_tty_is_inert() {
    let (mut indicator, writes) = fixture(false);
    indicator.start();
    indicator.stop();
    assert!(writes.lock().unwrap().is_empty());
}
#[tokio::test]
async fn drop_restores_cursor_and_owns_timer_cleanup() {
    let (mut indicator, writes) = fixture(true);
    indicator.start();
    drop(indicator);
    assert_eq!(writes.lock().unwrap().len(), 2);
}
#[test]
fn only_interactive_tty_without_help_engages() {
    use maho_core::project_trust::AppMode;
    assert!(should_show_startup_loading_indicator(
        AppMode::Interactive,
        true,
        false
    ));
    for mode in [AppMode::Print, AppMode::Json, AppMode::Rpc] {
        assert!(!should_show_startup_loading_indicator(mode, true, false));
    }
    assert!(!should_show_startup_loading_indicator(
        AppMode::Interactive,
        false,
        false
    ));
    assert!(!should_show_startup_loading_indicator(
        AppMode::Interactive,
        true,
        true
    ));
}
#[tokio::test]
async fn prompt_results_pass_through() {
    let (mut indicator, _) = fixture(true);
    indicator.start();
    assert_eq!(indicator.during_prompt(async { 42 }).await, 42);
    assert!(indicator.running());
}
#[tokio::test]
async fn rejected_prompt_resumes() {
    let (mut indicator, writes) = fixture(true);
    indicator.start();
    let result: Result<(), ()> = indicator.during_prompt(async { Err(()) }).await;
    assert!(result.is_err());
    assert_eq!(writes.lock().unwrap().len(), 3);
}
#[tokio::test]
async fn other_surface_writes_never_land_inside_the_frame() {
    let events = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = events.clone();
    let mut options = StartupLoadingIndicatorOptions::new(
        move |chunk| {
            let event = if chunk.ends_with("\x1b[?25h") {
                "erase"
            } else if chunk.contains("Loading") {
                "frame"
            } else {
                "unexpected"
            };
            sink.lock().expect("events").push(event.to_owned());
        },
        true,
    );
    options.frames = vec!["A".to_owned(), "B".to_owned()];
    let mut indicator = StartupLoadingIndicator::new(options);
    indicator.start();
    indicator.during_surface_write(|| events.lock().expect("events").push("diagnostic".to_owned()));
    assert_eq!(
        *events.lock().expect("events"),
        ["frame", "erase", "diagnostic", "frame"]
    );
}
#[tokio::test]
async fn surface_writes_run_when_the_indicator_is_inert() {
    let (mut indicator, writes) = fixture(false);
    assert_eq!(indicator.during_surface_write(|| 7), 7);
    assert!(writes.lock().expect("writes").is_empty());
}

#[test]
fn shared_profile_is_90ms_epoch_aligned() {
    // omo abb79507f4/f4f14bb344: one 90ms profile; boundary waits a full frame.
    // Full 10-frame cycle + negative wrap. Each of the two duplicated
    // profiles (this crate and `maho-utils::loading_spinner`) pins the same
    // literal vectors here, so drift in either copy fails its own test; the
    // two tests do not import each other.
    assert_eq!(SHARED_SPINNER_FRAME_MS, 90);
    let cycle: Vec<&str> = (0..10)
        .map(|index| shared_spinner_frame(index * 90))
        .collect();
    assert_eq!(cycle, ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]);
    let wrapped: Vec<&str> = (-10..0)
        .map(|index| shared_spinner_frame(index * 90))
        .collect();
    assert_eq!(wrapped, ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]);
    assert_eq!(shared_spinner_frame(100), "⠙");
    assert_eq!(delay_to_next_shared_frame(0), 90);
    assert_eq!(delay_to_next_shared_frame(100), 80);
    // omo f4f14bb344: a toast starting at 20ms repaints at 90/180ms boundaries.
    assert_eq!(delay_to_next_shared_frame(20), 70);
    assert_eq!(shared_spinner_frame(90), "⠙");
    assert_eq!(shared_spinner_frame(180), "⠹");
}

/// omo f892a2ae05: the animation window rides the monotonic clock, so a
/// wall-clock step neither shortens nor extends it. The wall offset is
/// injected (20ms at start) so the boundary grid is deterministic: grace
/// ends at wall 140ms, the first repaint lands on the next shared boundary
/// (wall 180ms = start+160ms), and every later gap is exactly 90ms.
/// Advancing the paused clock drives the same `next` deadlines the
/// production timer loop sleeps on (both go through `next_deadline`).
#[tokio::test(start_paused = true)]
async fn monotonic_schedule_ignores_wall_clock_steps() {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let output = writes.clone();
    let mut options = StartupLoadingIndicatorOptions::new(
        move |chunk| output.lock().expect("writes").push(chunk.to_owned()),
        true,
    );
    options.wall_origin_ms_override = Some(20);
    let mut indicator = StartupLoadingIndicator::new(options);
    let now = tokio::time::Instant::now();
    indicator.start();
    // Before grace elapses: no new frame, whatever the wall clock does.
    indicator.advance(now + Duration::from_millis(119));
    assert_eq!(writes.lock().unwrap().len(), 1);
    // The grace boundary only arms the animation: the first frame was already
    // drawn synchronously by start(), so +120 writes nothing new.
    indicator.advance(now + Duration::from_millis(120));
    assert_eq!(writes.lock().unwrap().len(), 1);
    // First repaint at wall 180ms (start+160), then every 90ms: 270, 360.
    // Writes: 1 initial frame + one per repaint deadline reached.
    let mut expected_writes = 1usize;
    for expected_ms in [160usize, 250, 340] {
        indicator.advance(now + Duration::from_millis(u64::try_from(expected_ms - 1).expect("ms")));
        assert_eq!(writes.lock().unwrap().len(), expected_writes);
        indicator.advance(now + Duration::from_millis(u64::try_from(expected_ms).expect("ms")));
        expected_writes += 1;
        assert_eq!(writes.lock().unwrap().len(), expected_writes);
    }
}

/// Custom interval on a custom frame set: the fixed interval schedule is
/// honored (no shared-boundary snapping), matching the pre-port behavior.
#[tokio::test(start_paused = true)]
async fn custom_interval_is_honored_on_custom_frames() {
    let writes = Arc::new(Mutex::new(Vec::new()));
    let output = writes.clone();
    let mut options = StartupLoadingIndicatorOptions::new(
        move |chunk| output.lock().expect("writes").push(chunk.to_owned()),
        true,
    );
    options.frames = vec!["A".to_owned(), "B".to_owned()];
    options.interval_ms = 200;
    let mut indicator = StartupLoadingIndicator::new(options);
    let now = tokio::time::Instant::now();
    indicator.start();
    indicator.advance(now + Duration::from_millis(319));
    assert_eq!(writes.lock().unwrap().len(), 1);
    indicator.advance(now + Duration::from_millis(320));
    assert_eq!(writes.lock().unwrap().len(), 2);
    assert!(writes.lock().unwrap()[1].contains('B'));
}
