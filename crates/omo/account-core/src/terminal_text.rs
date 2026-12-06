//! omo `packages/account-core/src/terminal-text.ts`: `terminalText` — strip VT control
//! sequences (as Node's `stripVTControlCharacters`), then every remaining
//! `\p{C}`/`\p{Zl}`/`\p{Zp}` character.

use std::sync::LazyLock;

use regex::Regex;

/// Node's `stripVTControlCharacters` pattern (`ansiPattern` in `lib/internal/util/inspect.js`),
/// 7-bit `ESC` and 8-bit C1 `CSI` (`\u009B`) introducers alike, OSC strings ending in BEL or
/// ST. Like Node it has no separate DCS/PM/APC form; their introducer and any leftover
/// control character are removed by `remaining_controls`.
fn vt_sequences() -> &'static Regex {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"[\x1B\x{9B}][\[\]()#;?]*",
            r"(?:(?:(?:(?:;[-a-zA-Z0-9/#&.:=?%@~_]+)*",
            r"|[a-zA-Z0-9]+(?:;[-a-zA-Z0-9/#&.:=?%@~_]*)*)?",
            r"(?:\x07|\x1B\\|\x{9C}))",
            r"|(?:(?:[0-9]{1,4}(?:;[0-9]{0,4})*)?[0-9A-PR-TZcf-ntqry=><~]))",
        ))
        .expect("static regex")
    });
    &RE
}

/// The remaining `[\p{C}\p{Zl}\p{Zp}]` characters.
fn remaining_controls() -> &'static Regex {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{C}\p{Zl}\p{Zp}]").expect("static regex"));
    &RE
}

/// Sanitize `value` for terminal display: no escape sequences, no control/format/unassigned
/// characters, no line or paragraph separators.
pub fn terminal_text(value: &str) -> String {
    let stripped = vt_sequences().replace_all(value, "");
    remaining_controls().replace_all(&stripped, "").into_owned()
}
