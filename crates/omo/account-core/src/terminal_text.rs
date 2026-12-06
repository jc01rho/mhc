//! omo `packages/account-core/src/terminal-text.ts`: `terminalText` — strip VT control
//! sequences (as Node's `stripVTControlCharacters`), then every remaining
//! `\p{C}`/`\p{Zl}`/`\p{Zp}` character.

use regex::Regex;

/// ANSI/VT escape sequences: CSI (`ESC [ ... final`), OSC (`ESC ] ... BEL/ST`), and
/// two-byte escapes.
fn vt_sequences() -> Regex {
    Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])")
        .expect("static regex")
}

/// The remaining `[\p{C}\p{Zl}\p{Zp}]` characters.
fn remaining_controls() -> Regex {
    Regex::new(r"[\p{C}\p{Zl}\p{Zp}]").expect("static regex")
}

/// Sanitize `value` for terminal display: no escape sequences, no control/format/unassigned
/// characters, no line or paragraph separators.
pub fn terminal_text(value: &str) -> String {
    let stripped = vt_sequences().replace_all(value, "");
    remaining_controls().replace_all(&stripped, "").into_owned()
}
