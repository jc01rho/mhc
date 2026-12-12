//! Ports of senpi `packages/tui/test/regression-3669-held-relayout-rows.test.ts` (#3669,
//! rows 16/46): with the scrollback replay hold on, a held frame must never leave a row that
//! was on screen out of the buffer, nor re-emit unchanged scrollback rows.

use std::cell::RefCell;
use std::rc::Rc;

use maho_tui::components::text::Text;
use maho_tui::terminal::{InputHandler, ResizeHandler, Terminal, TerminalError};
use maho_tui::tui::{Component, Container, ScrollbackReplayHold, TuiBase};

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
            ..Default::default()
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

fn row_key(row: &str) -> String {
    row.trim_end()
        .split(' ')
        .take(2)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Rows ever painted into the stream, in order (the scrollback a real terminal keeps).
fn painted_rows(out: &str) -> Vec<String> {
    let stripped = strip_ansi(out);
    stripped
        .replace('\r', "\n")
        .split('\n')
        .map(|row| row.trim_end().to_string())
        .filter(|row| !row.is_empty())
        .collect()
}

/// Strip ANSI escapes. `painted_rows` normalizes '\r' to the row separator separately:
/// the vt100 double used here keeps no scrollback lines, so the painted stream is the buffer
/// of record and its '\r' row starts carry the row boundaries.
fn strip_ansi(text: &str) -> String {
    let mut out = String::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            match chars.next() {
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('\x40'..='\x7e').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']') => {
                    for next in chars.by_ref() {
                        if next == '\x07' {
                            break;
                        }
                    }
                }
                _ => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn text(content: &str) -> Rc<RefCell<Text>> {
    Rc::new(RefCell::new(Text::with_padding(content, 0, 0)))
}

fn count_exact(rows: &[String], needle: &str) -> usize {
    rows.iter().filter(|row| row.as_str() == needle).count()
}

/// senpi#3669 case 1/3: a streamed table that re-lays out above the viewport while growing
/// must keep every row that was on screen; no table row reaches the buffer twice either.
#[test]
fn keeps_old_top_row_when_table_relayouts_above_viewport() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut base = TuiBase::new();
    base.set_mux_detector(Box::new(|| false));
    let header = text("card header 0");
    let table = text("");
    base.add_child(header.clone());
    base.add_child(table.clone());
    base.add_child(text(
        &(0..7)
            .map(|index| format!("live row {index}"))
            .collect::<Vec<_>>()
            .join("\n"),
    ));
    let layout = |table: &Rc<RefCell<Text>>, rows: usize, wrapped: bool| {
        let mut lines: Vec<String> = (0..rows)
            .map(|index| {
                let mut line = format!("row {index} ");
                while line.chars().count() < 6 + rows {
                    line.push('w');
                }
                line
            })
            .collect();
        if wrapped {
            lines.insert(1, "  row 0 continued".to_string());
        }
        table.borrow_mut().set_text(lines.join("\n"));
    };
    layout(&table, 6, true);
    base.prepare_start();
    base.after_terminal_start(&mut terminal);
    base.do_render(&mut terminal);
    base.set_scrollback_replay_hold(ScrollbackReplayHold::On);

    let mut seen: Vec<String> = Vec::new();
    let record_seen = |terminal: &CountingTerminal, seen: &mut Vec<String>| {
        let mut vt =
            maho_test_support::vterm::VirtualTerminal::new(terminal.columns, terminal.rows);
        vt.write(&terminal.out);
        for row in vt.viewport() {
            if !row.trim().is_empty() {
                let key = row_key(&row);
                if !seen.contains(&key) {
                    seen.push(key);
                }
            }
        }
    };
    record_seen(&terminal, &mut seen);
    for tick in 1..=6usize {
        header.borrow_mut().set_text(format!("card header {tick}"));
        layout(&table, 6 + tick, tick < 2);
        base.do_render(&mut terminal);
        record_seen(&terminal, &mut seen);
        let painted = painted_rows(&terminal.out);
        let buffer_keys: Vec<String> = painted.iter().map(|row| row_key(row)).collect();
        for key in &seen {
            assert!(
                buffer_keys.contains(key),
                "tick {tick}: {key} seen on screen is missing from the painted buffer"
            );
        }
    }
    assert_eq!(
        terminal.scrollback_clears, 0,
        "held: no replay during the turn"
    );
    let rows = painted_rows(&terminal.out);
    let table_keys: Vec<String> = rows
        .iter()
        .map(|row| row_key(row))
        .filter(|key| key.starts_with("row "))
        .collect();
    for key in &table_keys {
        assert_eq!(
            table_keys
                .iter()
                .filter(|candidate| *candidate == key)
                .count(),
            1,
            "no table row reaches the buffer twice: {key}"
        );
    }
}

/// senpi#3669 case 2/3: an insertion above the viewport is detected past identical rows
/// longer than twice the screen height, without re-pushing the repeated rows.
#[test]
fn detects_insertion_above_past_identical_rows() {
    let mut terminal = CountingTerminal::new(60, 13);
    let mut base = TuiBase::new();
    base.set_mux_detector(Box::new(|| false));
    let transcript = Rc::new(RefCell::new(Container::new()));
    let eval_output = text("eval line 0");
    transcript.borrow_mut().add_child(eval_output.clone());
    transcript.borrow_mut().add_child(text("card footer"));
    transcript.borrow_mut().add_child(text(
        &(0..30).map(|_| "same row").collect::<Vec<_>>().join("\n"),
    ));
    base.add_child(transcript);
    let status = text("Running eval (0s)");
    base.add_child(status.clone());
    let mut panel = vec!["btw: QUESTION".to_string()];
    panel.extend((0..9).map(|index| format!("answer {index}")));
    base.add_child(text(&panel.join("\n")));
    base.add_child(text("> editor"));
    base.prepare_start();
    base.after_terminal_start(&mut terminal);
    base.do_render(&mut terminal);
    base.set_scrollback_replay_hold(ScrollbackReplayHold::On);

    let mut eval_lines = vec!["eval line 0".to_string()];
    for second in 1..=10usize {
        eval_lines.push(format!("eval line {second}"));
        eval_output.borrow_mut().set_text(eval_lines.join("\n"));
        status
            .borrow_mut()
            .set_text(format!("Running eval ({second}s)"));
        base.do_render(&mut terminal);
    }

    let rows = painted_rows(&terminal.out);
    let unique: Vec<&String> = rows
        .iter()
        .filter(|row| row.as_str() != "same row")
        .collect();
    for (index, row) in unique.iter().enumerate() {
        assert!(
            !unique[..index].contains(row),
            "duplicate row {row:?} in {:?}",
            &rows[..10]
        );
    }
    assert_eq!(
        count_exact(&rows, "same row"),
        30,
        "the repeated rows are not pushed again"
    );
}

/// Row 46 case: no row crossed the old viewport top, so unchanged scrollback rows must not
/// be re-emitted.
#[test]
fn does_not_reemit_unchanged_scrollback_rows_when_top_row_disappears() {
    let mut terminal = CountingTerminal::new(60, 12);
    let mut base = TuiBase::new();
    base.set_mux_detector(Box::new(|| false));
    let header = text("card header 0");
    let spinner: Rc<RefCell<dyn Component>> = text("spinner line");
    let body_rows: Vec<String> = std::iter::once("alpha row".to_string())
        .chain((0..10).map(|index| format!("live {index}")))
        .collect();
    let body = text(&body_rows.join("\n"));
    base.add_child(header.clone());
    base.add_child(text(
        &(0..4)
            .map(|index| format!("above {index}"))
            .collect::<Vec<_>>()
            .join("\n"),
    ));
    base.add_child(spinner.clone());
    base.add_child(body.clone());
    base.prepare_start();
    base.after_terminal_start(&mut terminal);
    base.do_render(&mut terminal);
    base.set_scrollback_replay_hold(ScrollbackReplayHold::On);

    header.borrow_mut().set_text("card header 1");
    base.remove_child(&spinner);
    let mut next_body = body_rows.clone();
    next_body.push("live 10".to_string());
    body.borrow_mut().set_text(next_body.join("\n"));
    base.do_render(&mut terminal);

    let rows = painted_rows(&terminal.out);
    for row in ["above 0", "above 1", "above 2", "above 3", "alpha row"] {
        assert_eq!(count_exact(&rows, row), 1, "{row} reaches the buffer once");
    }
}
