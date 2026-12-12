//! Port of senpi `packages/tui/test/scrollback-replay-hold.test.ts` (#2836): while a reply
//! streams, content that re-lays out rows above the viewport must not replay the whole
//! scrollback (ESC[3J + full rewrite); held frames repaint only the viewport, and the stale
//! rows are corrected exactly once at the next key press.

use std::cell::RefCell;
use std::rc::Rc;

use maho_tui::components::text::Text;
use maho_tui::terminal::{InputHandler, ResizeHandler, Terminal, TerminalError};
use maho_tui::tui::{Container, ScrollbackReplayHold, TuiBase};

#[derive(Default)]
struct CountingTerminal {
    columns: u16,
    rows: u16,
    out: String,
    scrollback_clears: usize,
}

impl CountingTerminal {
    fn new(columns: u16, rows: u16) -> Self {
        Self {
            columns,
            rows,
            out: String::new(),
            scrollback_clears: 0,
        }
    }
}

impl Terminal for CountingTerminal {
    fn start(&mut self, _on_input: InputHandler, _on_resize: ResizeHandler) {}
    fn stop(&mut self) -> Result<(), TerminalError> {
        Ok(())
    }
    fn drain_input(&mut self, _max_ms: u64, _idle_ms: u64) {}
    fn write(&mut self, data: &str) {
        self.scrollback_clears += data.matches("\x1b[3J").count();
        self.out.push_str(data);
    }
    fn columns(&self) -> u16 {
        self.columns
    }
    fn rows(&self) -> u16 {
        self.rows
    }
    fn kitty_protocol_active(&self) -> bool {
        true
    }
    fn move_by(&mut self, _lines: i64) {}
    fn hide_cursor(&mut self) {}
    fn show_cursor(&mut self) {}
    fn clear_line(&mut self) {}
    fn clear_from_cursor(&mut self) {}
    fn clear_screen(&mut self) {
        self.write("\x1b[2J\x1b[H");
    }
    fn set_title(&mut self, _title: &str) {}
    fn set_progress(&mut self, _active: bool) {}
}

/// A streamed table whose column width grows with each row, so every earlier row re-renders wider.
fn growing_table(rows: usize) -> String {
    let mut lines = vec!["| name | value |".to_string()];
    for row in 0..rows {
        lines.push(format!("| r{} | v{} |", "x".repeat(row), row));
    }
    let width = lines
        .iter()
        .map(|line| line.chars().count())
        .max()
        .unwrap_or(0);
    // Upstream pads with '.' (`line.padEnd(width, ".")`): `Text` already pads every row to the
    // terminal width with spaces, so space padding would leave earlier rows unchanged and the
    // frame would never re-lay out rows above the viewport.
    lines
        .iter()
        .map(|line| {
            let mut padded = line.clone();
            while padded.chars().count() < width {
                padded.push('.');
            }
            padded
        })
        .collect::<Vec<_>>()
        .join("\n")
}

struct Fixture {
    base: TuiBase,
    live: Rc<RefCell<Text>>,
}

impl Fixture {
    fn new(mux: bool, terminal: &mut CountingTerminal) -> Self {
        let mut base = TuiBase::new();
        base.set_mux_detector(Box::new(move || mux));
        let chat = Rc::new(RefCell::new(Container::new()));
        for index in 0..6 {
            chat.borrow_mut()
                .add_child(Rc::new(RefCell::new(Text::with_padding(
                    format!("earlier {index}"),
                    0,
                    0,
                ))));
        }
        let live = Rc::new(RefCell::new(Text::with_padding("", 0, 0)));
        chat.borrow_mut().add_child(live.clone());
        base.add_child(chat);
        base.add_child(Rc::new(RefCell::new(Text::with_padding(
            "> editor".to_string(),
            0,
            0,
        ))));
        base.prepare_start();
        base.after_terminal_start(terminal);
        base.do_render(terminal);
        Self { base, live }
    }

    fn stream(&mut self, rows: usize, terminal: &mut CountingTerminal) {
        self.live.borrow_mut().set_text(growing_table(rows));
        self.base.do_render(terminal);
    }
}

fn viewport_text(terminal: &CountingTerminal) -> String {
    let mut vt = maho_test_support::vterm::VirtualTerminal::new(terminal.columns, terminal.rows);
    vt.write(&terminal.out);
    vt.viewport().join("\n")
}

#[test]
fn streams_relaying_out_table_without_scrollback_replay() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut fixture = Fixture::new(false, &mut terminal);
    fixture
        .base
        .set_scrollback_replay_hold(ScrollbackReplayHold::On);
    for rows in 1..=30 {
        fixture.stream(rows, &mut terminal);
    }
    assert_eq!(terminal.scrollback_clears, 0);
    assert!(viewport_text(&terminal).contains("v29"));
}

#[test]
fn corrects_stale_rows_exactly_once_at_next_key_press() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut fixture = Fixture::new(false, &mut terminal);
    fixture
        .base
        .set_scrollback_replay_hold(ScrollbackReplayHold::On);
    for rows in 1..=30 {
        fixture.stream(rows, &mut terminal);
    }
    fixture
        .base
        .set_scrollback_replay_hold(ScrollbackReplayHold::UntilInput);
    fixture.base.do_render(&mut terminal);
    assert_eq!(terminal.scrollback_clears, 0, "no replay at turn end");

    fixture.base.handle_terminal_input("a", false);
    fixture.base.do_render(&mut terminal);
    assert_eq!(
        terminal.scrollback_clears, 1,
        "one catch-up replay on the key press"
    );

    fixture.base.handle_terminal_input("b", false);
    fixture.base.do_render(&mut terminal);
    assert_eq!(terminal.scrollback_clears, 1, "no second replay");
}

#[test]
fn still_replays_immediately_when_idle() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut fixture = Fixture::new(false, &mut terminal);
    for rows in 1..=30 {
        fixture.stream(rows, &mut terminal);
    }
    assert!(terminal.scrollback_clears > 0);
}

#[test]
fn leaves_multiplexer_path_unchanged() {
    for hold in [false, true] {
        let mut terminal = CountingTerminal::new(60, 12);
        let mut fixture = Fixture::new(true, &mut terminal);
        if hold {
            fixture
                .base
                .set_scrollback_replay_hold(ScrollbackReplayHold::On);
        }
        for rows in 1..=30 {
            fixture.stream(rows, &mut terminal);
        }
        assert_eq!(terminal.scrollback_clears, 0);
    }
}

#[test]
fn does_not_catch_up_on_terminal_reports() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut fixture = Fixture::new(false, &mut terminal);
    fixture
        .base
        .set_scrollback_replay_hold(ScrollbackReplayHold::On);
    for rows in 1..=30 {
        fixture.stream(rows, &mut terminal);
    }
    fixture
        .base
        .set_scrollback_replay_hold(ScrollbackReplayHold::UntilInput);
    for report in [
        "\x1b[<65;10;5M",
        "\x1b[?997;1n",
        "\x1b[6;20;10t",
        "\x1b]11;rgb:0000/0000/0000\x07",
        "\x1b[12;40R",
    ] {
        fixture.base.handle_terminal_input(report, false);
        fixture.base.do_render(&mut terminal);
    }
    assert_eq!(terminal.scrollback_clears, 0);
}

#[test]
fn releases_hold_after_turn_so_later_updates_replay_again() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut fixture = Fixture::new(false, &mut terminal);
    fixture
        .base
        .set_scrollback_replay_hold(ScrollbackReplayHold::On);
    for rows in 1..=20 {
        fixture.stream(rows, &mut terminal);
    }
    fixture
        .base
        .set_scrollback_replay_hold(ScrollbackReplayHold::UntilInput);
    fixture.stream(21, &mut terminal);
    assert_eq!(terminal.scrollback_clears, 0, "still held before any key");

    fixture.base.handle_terminal_input("a", false);
    fixture.base.do_render(&mut terminal);
    assert_eq!(terminal.scrollback_clears, 1, "the key catches up once");
    for rows in 22..=30 {
        fixture.stream(rows, &mut terminal);
    }
    assert!(
        terminal.scrollback_clears > 1,
        "released: idle updates replay again"
    );
}

#[test]
fn keeps_hold_across_reset_for_stop_handover() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut fixture = Fixture::new(false, &mut terminal);
    fixture
        .base
        .set_scrollback_replay_hold(ScrollbackReplayHold::On);
    for rows in 1..=15 {
        fixture.stream(rows, &mut terminal);
    }
    fixture.base.reset_for_stop();
    fixture.base.prepare_start();
    fixture.base.after_terminal_start(&mut terminal);
    fixture.base.reset_forced_render_state();
    fixture.base.do_render(&mut terminal);
    let clears = terminal.scrollback_clears;
    for rows in 16..=30 {
        fixture.stream(rows, &mut terminal);
    }
    assert_eq!(terminal.scrollback_clears, clears);
}

#[test]
fn counts_legacy_alt_bracket_keys_as_keys() {
    for key in ["\x1b]", "\x1bP", "\x1b_"] {
        let mut terminal = CountingTerminal::new(60, 12);
        let mut fixture = Fixture::new(false, &mut terminal);
        fixture
            .base
            .set_scrollback_replay_hold(ScrollbackReplayHold::On);
        for rows in 1..=30 {
            fixture.stream(rows, &mut terminal);
        }
        fixture
            .base
            .set_scrollback_replay_hold(ScrollbackReplayHold::UntilInput);
        fixture.base.handle_terminal_input(key, false);
        fixture.base.do_render(&mut terminal);
        assert_eq!(terminal.scrollback_clears, 1, "catch-up on {key:?}");
    }
}

/// Output-equivalence guard for the non-hold path: without any hold armed, growing and then
/// shrinking a streamed table above the viewport must leave the screen exactly as a fresh
/// render of the final content (the grow/shrink split of upstream's resized bounded path).
#[test]
fn non_hold_grow_then_shrink_matches_fresh_render() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut fixture = Fixture::new(false, &mut terminal);
    for rows in 1..=30 {
        fixture.stream(rows, &mut terminal);
    }
    for rows in (1..30).rev() {
        fixture.stream(rows, &mut terminal);
    }
    let streamed = viewport_text(&terminal);

    let mut fresh_terminal = CountingTerminal::new(60, 12);
    let mut fresh = Fixture::new(false, &mut fresh_terminal);
    fresh.stream(1, &mut fresh_terminal);
    let fresh_screen = viewport_text(&fresh_terminal);

    assert_eq!(
        streamed, fresh_screen,
        "grow/shrink without hold leaves the fresh screen"
    );
}
