//! Port of senpi `packages/tui/test/scrollback-replay-hold.test.ts` (#2836): while a reply
//! streams, content that re-lays out rows above the viewport must not replay the whole
//! scrollback (ESC[3J + full rewrite); held frames repaint only the viewport, and the stale
//! rows are corrected exactly once at the next key press.

use std::cell::RefCell;
use std::rc::Rc;

use maho_tui::components::text::Text;
use maho_tui::tui::{Container, ScrollbackReplayHold, TuiBase};

use crate::common::CountingTerminal;
use crate::regression_3669_tests::{ScrollBuffer, screen_rows};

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
    // The ScrollBuffer model (shared with the 3669 tests), not the vt100 double: the unwind
    // after a full replay scrolls rows above the viewport into scrollback, which the
    // zero-scrollback vt100 drops, so the streamed and fresh screens diverge only in the
    // harness, not in the painted stream. Production output is asserted through the model.
    let mut buffer = ScrollBuffer::new(terminal.columns, terminal.rows);
    buffer.write(&terminal.out);
    buffer.viewport().join("\n")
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

/// Non-hold grow/shrink, upstream's observable: growing replays the scrollback
/// (`ESC[3J`) once rows move above the viewport, so the earlier rows are gone from
/// scrollback; shrinking then clears the stale tail differentially. The final screen
/// is the last content rows plus blanks -- not a fresh render, which never scrolled.
/// (tui.ts @6bb1d579da: replay dispatch `lineCountDelta !== 0`, shrink tail-clear in
/// the differential path; no upstream test asserts fresh-render equality here.)
#[test]
fn non_hold_grow_then_shrink_matches_upstream_screen() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut fixture = Fixture::new(false, &mut terminal);
    for rows in 1..=30 {
        fixture.stream(rows, &mut terminal);
    }
    for rows in (1..30).rev() {
        fixture.stream(rows, &mut terminal);
    }
    let streamed = viewport_text(&terminal);
    let expected = "| name | value |\n| r | v0 |......\n> editor\n\n\n\n\n\n\n\n\n";
    assert_eq!(
        streamed, expected,
        "grow replays (earlier rows cleared), shrink clears the tail differentially"
    );
    assert!(
        terminal.scrollback_clears > 0,
        "grow replayed the scrollback at least once"
    );
}
