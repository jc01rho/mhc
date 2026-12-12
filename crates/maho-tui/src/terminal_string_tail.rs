//! Port of senpi `packages/tui/src/terminal-string-tail.ts` (#4352): terminal string sequences
//! (APC `ESC _`, DCS `ESC P`, OSC `ESC ]`) end only at ST (`ESC \` or BEL). When the stdin flush
//! timer releases the head of one before its tail is read, the tail must be dropped as part of
//! that report instead of being framed as typed text.

/// How long a released head or a pending tail stays open for the rest of its sequence. A terminal
/// writes a report at once, so its pieces arrive within read latency; input after this gap is
/// typing, never a tail.
pub const STRING_TAIL_WINDOW_MS: u64 = 1_000;

const STRING_INTRODUCERS: [&str; 3] = ["\x1b_", "\x1bP", "\x1b]"];

/// The 8-bit C1 string controls and their 7-bit forms.
pub fn normalize_c1_string_controls(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\u{0090}' => "\x1bP".to_string(),
            '\u{009c}' => "\x1b\\".to_string(),
            '\u{009d}' => "\x1b]".to_string(),
            '\u{009f}' => "\x1b_".to_string(),
            other => other.to_string(),
        })
        .collect()
}

fn report_body_starts(introducer_second: char, body: &str) -> bool {
    match introducer_second {
        '_' => body.starts_with('G'),
        'P' => body
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || matches!(c, '!' | '$' | '+' | '=' | '>' | '|')),
        ']' => body.chars().next().is_some_and(|c| c.is_ascii_digit()),
        _ => false,
    }
}

/// Whether `next`, the read after the flush timer released `released`, is the rest of the same
/// string sequence. A released introducer with a body always continues. A released bare
/// introducer (or lone ESC) is also a legacy Alt key or Escape, so it continues only into a
/// multi-character read whose body starts the way a terminal report does; typing delivers one
/// key per read, and typed words do not start that way.
pub fn continues_string_sequence(released: &str, next: &str) -> bool {
    let joined = format!("{released}{next}");
    let Some(introducer) = STRING_INTRODUCERS
        .iter()
        .find(|candidate| joined.starts_with(**candidate))
    else {
        return false;
    };
    if released.chars().count() > 2 {
        return true;
    }
    next.chars().count() > 1
        && introducer
            .chars()
            .nth(1)
            .is_some_and(|second| report_body_starts(second, &joined[2..]))
}

/// How much of `next` the introducer itself occupies (0, 1 or 2 bytes already released).
pub fn introducer_remainder_length(released: &str) -> usize {
    2usize.saturating_sub(released.chars().count())
}

/// Where a pending string-tail scan landed in the current read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringTailScan {
    /// The body ended; keep input from this byte index onward.
    End { index: usize },
    /// The body is still pending; `after_esc` means the tail now ends with a possible ST's ESC.
    Pending { after_esc: bool },
}

/// Finds where a string sequence body that started in an earlier read ends in `text`. `after_esc`
/// means the previous read ended with the ESC of a possible ST. The body ends after ST or BEL;
/// an ESC that does not start ST, or any other control character, is new input and is kept.
pub fn scan_string_tail(text: &str, after_esc: bool) -> StringTailScan {
    if after_esc && !text.is_empty() {
        return StringTailScan::End {
            index: usize::from(text.starts_with('\\')),
        };
    }
    for (index, ch) in text.char_indices() {
        let code = ch as u32;
        if code == 0x1b {
            let rest = &text[index + 1..];
            if rest.is_empty() {
                return StringTailScan::Pending { after_esc: true };
            }
            return StringTailScan::End {
                index: if rest.starts_with('\\') {
                    index + 2
                } else {
                    index
                },
            };
        }
        if code == 0x07 {
            return StringTailScan::End { index: index + 1 };
        }
        if code < 0x20 || code == 0x7f {
            return StringTailScan::End { index };
        }
    }
    StringTailScan::Pending { after_esc }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_only_the_four_c1_string_controls() {
        assert_eq!(
            normalize_c1_string_controls("\u{0090}\u{009c}\u{009d}\u{009f}x"),
            "\x1bP\x1b\\\x1b]\x1b_x"
        );
    }

    #[test]
    fn continues_only_for_report_shaped_bodies_after_a_bare_introducer() {
        assert!(continues_string_sequence("\x1b", "]10;x"));
        assert!(continues_string_sequence("\x1b_", "Ga=1"));
        assert!(!continues_string_sequence("\x1b", "Please"));
        assert!(!continues_string_sequence("\x1b_", "x"));
        assert!(continues_string_sequence("\x1b_Ga=d", ",i=1"));
    }

    #[test]
    fn scans_to_st_bel_or_new_input() {
        assert_eq!(
            scan_string_tail("abc\x1b\\rest", false),
            StringTailScan::End { index: 5 }
        );
        assert_eq!(
            scan_string_tail("abc\x07rest", false),
            StringTailScan::End { index: 4 }
        );
        assert_eq!(
            scan_string_tail("abc\x1b", false),
            StringTailScan::Pending { after_esc: true }
        );
        assert_eq!(
            scan_string_tail("\\rest", true),
            StringTailScan::End { index: 1 }
        );
        assert_eq!(
            scan_string_tail("rest", true),
            StringTailScan::End { index: 0 }
        );
    }
}
