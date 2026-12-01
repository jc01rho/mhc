//! Parse-break warnings for the edit and write results (senpi#7234, senpi#7256). A JS, TS or JSON file that parsed
//! before the call and does not parse after it gets one advisory block naming the first syntax error; the call still
//! succeeds. JSON is checked in process against the ECMA-404 grammar `JSON.parse` implements; JS/TS is checked by
//! `Bun.Transpiler` in a `bun` found on `PATH`, and without one only JSON is checked (senpi checks JS/TS only when it
//! runs on Bun).

use serde_json::Value;
use std::{future::Future, path::PathBuf, pin::Pin, process::Stdio, sync::Arc, time::Duration};
use tokio::io::AsyncWriteExt;

/// Larger files get no verdict, so the check stays cheap: 1 MiB of text, counted in UTF-16 code units.
pub const SYNTAX_CHECK_MAX_LENGTH: usize = 1024 * 1024;

/// A `bun` that has not answered by then gives no verdict.
const BUN_PARSE_TIMEOUT: Duration = Duration::from_secs(5);

/// 1-based line and column; columns count UTF-16 code units, as `JSON.parse` offsets do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextPosition {
    pub line: usize,
    pub column: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyntaxErrorReport {
    pub message: String,
    /// Present only when the parser reports a position.
    pub position: Option<TextPosition>,
}

/// A check that gives no verdict (unsupported file type, too large, no parser, a failure that is not a syntax error)
/// is `None` at the call sites.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyntaxVerdict {
    Ok,
    Broken(SyntaxErrorReport),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScriptLoader {
    Js,
    Jsx,
    Ts,
    Tsx,
}

impl ScriptLoader {
    /// The `Bun.Transpiler` loader name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Js => "js",
            Self::Jsx => "jsx",
            Self::Ts => "ts",
            Self::Tsx => "tsx",
        }
    }

    /// .mjs and .cjs are plain ECMAScript modules, and TypeScript allows JSX only in .tsx, so .mts and .cts parse as
    /// .ts. .js keeps JSX because React toolchains (and Bun) accept JSX in .js files; the limitation is that JSX
    /// added to a .js file meant for plain Node gets no warning.
    fn for_extension(extension: &str) -> Option<Self> {
        match extension {
            "mjs" | "cjs" => Some(Self::Js),
            "js" | "jsx" => Some(Self::Jsx),
            "ts" | "mts" | "cts" => Some(Self::Ts),
            "tsx" => Some(Self::Tsx),
            _ => None,
        }
    }
}

/// Parses `code` with `loader`; `None` is no verdict.
pub type ScriptParser = Arc<
    dyn Fn(String, ScriptLoader) -> Pin<Box<dyn Future<Output = Option<SyntaxVerdict>> + Send>>
        + Send
        + Sync,
>;

/// The parse check behind the parse-break warning. `Default` checks JSON only.
#[derive(Clone, Default)]
pub struct SyntaxChecker {
    parse_script: Option<ScriptParser>,
}

impl SyntaxChecker {
    /// JSON plus JS/TS through `parse_script`; tests pass a stand-in for `bun`.
    pub fn with_script_parser(parse_script: ScriptParser) -> Self {
        Self {
            parse_script: Some(parse_script),
        }
    }

    /// The edit and write tools' default: JSON, plus JS/TS through a `bun` on `PATH` when there is one.
    pub fn local() -> Self {
        let parse_script: ScriptParser = Arc::new(|code, loader| Box::pin(bun_parse(code, loader)));
        Self::with_script_parser(parse_script)
    }

    pub async fn check(&self, path: &str, content: &str) -> Option<SyntaxVerdict> {
        if exceeds_check_limit(content) {
            return None;
        }
        let extension = extension_of(path);
        if extension == "json" {
            return Some(check_json(content));
        }
        let loader = ScriptLoader::for_extension(&extension)?;
        let parse_script = self.parse_script.as_ref()?;
        parse_script(content.to_owned(), loader).await
    }
}

fn exceeds_check_limit(content: &str) -> bool {
    // UTF-16 code units never outnumber UTF-8 bytes, so only a long text needs counting.
    content.len() > SYNTAX_CHECK_MAX_LENGTH
        && content.encode_utf16().count() > SYNTAX_CHECK_MAX_LENGTH
}

fn extension_of(path: &str) -> String {
    let name = path
        .rsplit(|separator| separator == '/' || separator == '\\')
        .next()
        .unwrap_or(path);
    match name.rfind('.') {
        Some(dot) if dot > 0 => name[dot + 1..].to_lowercase(),
        _ => String::new(),
    }
}

/// The verdict and the position are the offset where the ECMA-404 grammar stops. senpi takes the message from the
/// runtime's `JSON.parse`; here it names the offending character, or the end of the input, the way V8 does.
fn check_json(content: &str) -> SyntaxVerdict {
    let Some(offset) = strict_json_error_offset(content) else {
        return SyntaxVerdict::Ok;
    };
    let message = match content.get(offset..).and_then(|rest| rest.chars().next()) {
        Some(found) => format!("Unexpected token {found:?} in JSON"),
        None => "Unexpected end of JSON input".to_owned(),
    };
    SyntaxVerdict::Broken(SyntaxErrorReport {
        message,
        position: Some(line_and_column(content, offset, false)),
    })
}

/// The byte offset where strict parsing of `text` first fails, or `None` when it parses. The grammar is ECMA-404, the
/// one `JSON.parse` implements, so the first offset at which no valid JSON text can continue is the error; a text
/// that ends early fails at its length. Linear in the text length; nesting is held in a vector, not on the stack.
pub fn strict_json_error_offset(text: &str) -> Option<usize> {
    JsonScanner {
        bytes: text.as_bytes(),
        pos: 0,
    }
    .error_offset()
}

struct JsonScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl JsonScanner<'_> {
    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_whitespace(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.pos += 1;
        }
    }

    fn digits(&mut self) -> bool {
        let start = self.pos;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.pos += 1;
        }
        self.pos > start
    }

    fn number(&mut self) -> bool {
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        if self.peek() == Some(b'0') {
            self.pos += 1;
        } else if !self.digits() {
            return false;
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !self.digits() {
                return false;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !self.digits() {
                return false;
            }
        }
        true
    }

    /// Bytes of a multi-byte character are all at least 0x80, so they pass as string content one by one.
    fn string(&mut self) -> bool {
        self.pos += 1;
        loop {
            let Some(byte) = self.peek() else {
                return false;
            };
            if byte == b'"' {
                self.pos += 1;
                return true;
            }
            if byte < b' ' {
                return false;
            }
            self.pos += 1;
            if byte != b'\\' {
                continue;
            }
            match self.peek() {
                Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => self.pos += 1,
                Some(b'u') => {
                    self.pos += 1;
                    for _ in 0..4 {
                        if !self.peek().is_some_and(|digit| digit.is_ascii_hexdigit()) {
                            return false;
                        }
                        self.pos += 1;
                    }
                }
                _ => return false,
            }
        }
    }

    fn literal(&mut self, word: &[u8]) -> bool {
        for &expected in word {
            if self.peek() != Some(expected) {
                return false;
            }
            self.pos += 1;
        }
        true
    }

    fn scalar(&mut self) -> bool {
        match self.peek() {
            Some(b'"') => self.string(),
            Some(b'-' | b'0'..=b'9') => self.number(),
            Some(b't') => self.literal(b"true"),
            Some(b'f') => self.literal(b"false"),
            Some(b'n') => self.literal(b"null"),
            _ => false,
        }
    }

    /// An object member's key and colon; the value follows.
    fn member_key(&mut self) -> bool {
        self.skip_whitespace();
        if self.peek() != Some(b'"') || !self.string() {
            return false;
        }
        self.skip_whitespace();
        if self.peek() != Some(b':') {
            return false;
        }
        self.pos += 1;
        true
    }

    fn error_offset(&mut self) -> Option<usize> {
        let mut closers: Vec<u8> = Vec::new();
        loop {
            // A value starts here.
            self.skip_whitespace();
            match self.peek() {
                Some(open @ (b'{' | b'[')) => {
                    let closer = if open == b'{' { b'}' } else { b']' };
                    self.pos += 1;
                    self.skip_whitespace();
                    if self.peek() == Some(closer) {
                        self.pos += 1;
                    } else {
                        closers.push(closer);
                        if closer == b'}' && !self.member_key() {
                            return Some(self.pos);
                        }
                        continue;
                    }
                }
                _ => {
                    if !self.scalar() {
                        return Some(self.pos);
                    }
                }
            }
            // A value ended: close containers until a comma asks for the next value.
            loop {
                self.skip_whitespace();
                let Some(&closer) = closers.last() else {
                    return (self.pos != self.bytes.len()).then_some(self.pos);
                };
                let found = self.peek();
                if found == Some(closer) {
                    self.pos += 1;
                    closers.pop();
                    continue;
                }
                if found != Some(b',') {
                    return Some(self.pos);
                }
                self.pos += 1;
                if closer == b'}' && !self.member_key() {
                    return Some(self.pos);
                }
                break;
            }
        }
    }
}

/// The line and column of byte `offset` in `content`. A lone LF, a lone CR and a CRLF pair are one line break each;
/// scripts also break lines at U+2028 and U+2029, as ECMAScript does, while JSON does not.
pub fn line_and_column(content: &str, offset: usize, script_line_breaks: bool) -> TextPosition {
    let prefix = content.get(..offset).unwrap_or(content);
    let mut line = 1;
    let mut column = 1;
    for (index, found) in prefix.char_indices() {
        let is_break = found == '\n'
            || (found == '\r' && content.as_bytes().get(index + 1) != Some(&b'\n'))
            || (script_line_breaks && matches!(found, '\u{2028}' | '\u{2029}'));
        if is_break {
            line += 1;
            column = 1;
        } else {
            column += found.len_utf16();
        }
    }
    TextPosition { line, column }
}

/// Runs in `bun -e`: reads the code from stdin, scans it with `Bun.Transpiler` and prints a JSON verdict, `null` when
/// there is none. A syntax error is a `BuildMessage`, or an AggregateError of them whose first is the first error; a
/// stack overflow says nothing about the syntax.
const BUN_SCAN_SCRIPT: &str = r#"const loader = process.argv[process.argv.length - 1];
const code = await Bun.stdin.text();
function report(error) {
  if (error instanceof AggregateError) return Array.isArray(error.errors) ? report(error.errors[0]) : null;
  if (!(error instanceof Error) || error.name !== "BuildMessage" || error.message === "Maximum call stack size exceeded") return null;
  const position = error.position;
  const field = (key) => (position !== null && typeof position === "object" && typeof position[key] === "number" ? position[key] : null);
  return { ok: false, message: error.message, line: field("line"), column: field("column"), offset: field("offset") };
}
let verdict;
try {
  new Bun.Transpiler({ loader }).scan(code);
  verdict = { ok: true };
} catch (error) {
  verdict = report(error);
}
process.stdout.write(JSON.stringify(verdict));
"#;

fn find_bun() -> Option<PathBuf> {
    crate::bash_sandbox::find_in_path(if cfg!(windows) { "bun.exe" } else { "bun" })
}

async fn bun_parse(code: String, loader: ScriptLoader) -> Option<SyntaxVerdict> {
    let bun = find_bun()?;
    // An empty private directory, so no bunfig.toml preload or .env of the edited project runs with the check.
    let cwd = tempfile::tempdir().ok()?;
    let child = tokio::process::Command::new(bun)
        .arg("-e")
        .arg(BUN_SCAN_SCRIPT)
        .arg(loader.as_str())
        .current_dir(cwd.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let output = tokio::time::timeout(BUN_PARSE_TIMEOUT, run_bun(child, code.as_bytes()))
        .await
        .ok()??;
    if !output.status.success() {
        return None;
    }
    let verdict: Value = serde_json::from_slice(&output.stdout).ok()?;
    bun_verdict(&verdict, &code)
}

async fn run_bun(mut child: tokio::process::Child, input: &[u8]) -> Option<std::process::Output> {
    let mut stdin = child.stdin.take()?;
    stdin.write_all(input).await.ok()?;
    drop(stdin);
    child.wait_with_output().await.ok()
}

/// The verdict `BUN_SCAN_SCRIPT` printed for `code`.
fn bun_verdict(verdict: &Value, code: &str) -> Option<SyntaxVerdict> {
    if verdict.get("ok")?.as_bool()? {
        return Some(SyntaxVerdict::Ok);
    }
    let message = verdict.get("message")?.as_str()?.to_owned();
    let field = |key: &str| {
        verdict
            .get(key)
            .and_then(Value::as_u64)
            .and_then(|value| usize::try_from(value).ok())
    };
    Some(SyntaxVerdict::Broken(SyntaxErrorReport {
        position: bun_position(code, field("line"), field("column"), field("offset")),
        message,
    }))
}

/// Bun's position carries a UTF-8 byte `offset` and a 1-based line and column, and its column is one short after a
/// lone CR. The position is recomputed from the offset with the shared line rule where the lines agree; otherwise
/// Bun's own line and column stand (an end-of-file error sits at the end of the last line, not after its line break).
fn bun_position(
    code: &str,
    line: Option<usize>,
    column: Option<usize>,
    offset: Option<usize>,
) -> Option<TextPosition> {
    let computed = offset
        .filter(|&offset| code.is_char_boundary(offset))
        .map(|offset| line_and_column(code, offset, true));
    match computed {
        Some(computed) if Some(computed.line) == line => Some(computed),
        _ => Some(TextPosition {
            line: line?,
            column: column?,
        }),
    }
}

/// A leading byte order mark is not content: `JSON.parse` rejects it, editors and most loaders skip it.
fn without_bom(content: &str) -> &str {
    content.strip_prefix('\u{feff}').unwrap_or(content)
}

/// The error `after` introduces: it does not parse, and `before` parsed or is a new file.
async fn introduced_error(
    checker: &SyntaxChecker,
    path: &str,
    before: Option<&str>,
    after: &str,
) -> Option<SyntaxErrorReport> {
    let Some(SyntaxVerdict::Broken(error)) = checker.check(path, after).await else {
        return None;
    };
    if let Some(before) = before
        && checker.check(path, before).await != Some(SyntaxVerdict::Ok)
    {
        return None;
    }
    Some(error)
}

fn warning_text(error: &SyntaxErrorReport, created: bool) -> String {
    let at = match error.position {
        Some(TextPosition { line, column }) if line > 0 && column > 0 => {
            format!(" at {line}:{column}")
        }
        _ => String::new(),
    };
    let location = format!("First syntax error{at}: {}.", error.message);
    if created {
        format!(
            "Warning: the written file does not parse. {location} The file was written; re-read that region and fix it."
        )
    } else {
        format!(
            "Warning: this file parsed before the edit and does not parse after it. {location} The edit was applied; re-read that region and fix it."
        )
    }
}

/// The warning to append to a successful edit or write result, or `None`. `before` is the content before the call,
/// or `None` for a newly created file, which counts as having parsed. Advisory only: a check that fails costs the
/// warning, never the result.
pub async fn parse_break_warning(
    checker: &SyntaxChecker,
    path: &str,
    before: Option<&str>,
    after: &str,
) -> Option<String> {
    let error =
        introduced_error(checker, path, before.map(without_bom), without_bom(after)).await?;
    Some(warning_text(&error, before.is_none()))
}

/// `summary`, followed by `warning` as its own paragraph when there is one.
pub fn with_parse_break_warning(summary: String, warning: Option<String>) -> String {
    match warning {
        Some(warning) => format!("{summary}\n\n{warning}"),
        None => summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    /// A stand-in for Bun.Transpiler: code containing `BROKEN` fails at that offset, anything else parses. It counts
    /// its calls and records the loaders it was asked for.
    struct StandIn {
        checker: SyntaxChecker,
        calls: Arc<AtomicUsize>,
        loaders: Arc<Mutex<Vec<ScriptLoader>>>,
    }

    fn stand_in() -> StandIn {
        let calls = Arc::new(AtomicUsize::new(0));
        let loaders = Arc::new(Mutex::new(Vec::new()));
        let (counted, recorded) = (Arc::clone(&calls), Arc::clone(&loaders));
        let parse_script: ScriptParser = Arc::new(move |code: String, loader| {
            counted.fetch_add(1, Ordering::SeqCst);
            recorded.lock().expect("loaders").push(loader);
            Box::pin(async move {
                Some(match code.find("BROKEN") {
                    Some(offset) => SyntaxVerdict::Broken(SyntaxErrorReport {
                        message: "Unexpected identifier".into(),
                        position: Some(line_and_column(&code, offset, true)),
                    }),
                    None => SyntaxVerdict::Ok,
                })
            })
        });
        StandIn {
            checker: SyntaxChecker::with_script_parser(parse_script),
            calls,
            loaders,
        }
    }

    #[tokio::test]
    async fn valid_files_warn_nothing() {
        let StandIn { checker, .. } = stand_in();
        assert_eq!(
            parse_break_warning(&checker, "a.ts", Some("let a = 1;"), "let a = 2;").await,
            None
        );
        assert_eq!(
            parse_break_warning(
                &checker,
                "a.json",
                Some("{\"a\":1}"),
                "{\"a\": [1, 2.5e3, true, null, \"\\u00e9\"]}"
            )
            .await,
            None
        );
        assert_eq!(
            parse_break_warning(&checker, "new.json", None, "[]").await,
            None
        );
    }

    #[tokio::test]
    async fn broken_script_edit_warns_with_position() {
        let StandIn {
            checker, loaders, ..
        } = stand_in();
        let warning = parse_break_warning(
            &checker,
            "src/a.ts",
            Some("let a = 1;\n"),
            "let a = 1;\nlet BROKEN\n",
        )
        .await
        .expect("warning");
        assert!(
            warning.starts_with(
                "Warning: this file parsed before the edit and does not parse after it."
            )
        );
        assert!(warning.contains("First syntax error at 2:5: Unexpected identifier."));
        assert!(warning.ends_with("The edit was applied; re-read that region and fix it."));
        assert_eq!(
            *loaders.lock().expect("loaders"),
            vec![ScriptLoader::Ts, ScriptLoader::Ts]
        );
    }

    #[tokio::test]
    async fn broken_new_script_warns_as_written() {
        let StandIn { checker, calls, .. } = stand_in();
        let warning = parse_break_warning(&checker, "a.jsx", None, "BROKEN")
            .await
            .expect("warning");
        assert!(
            warning
                .starts_with("Warning: the written file does not parse. First syntax error at 1:1")
        );
        assert!(warning.ends_with("The file was written; re-read that region and fix it."));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn broken_json_warns_with_the_offset_position() {
        let checker = SyntaxChecker::default();
        let warning = parse_break_warning(
            &checker,
            "data.json",
            Some("{\"a\": 1}"),
            "{\r\n  \"a\": 1,\r\n}",
        )
        .await
        .expect("warning");
        assert!(warning.contains("First syntax error at 3:1: Unexpected token '}' in JSON."));
        let truncated = parse_break_warning(&checker, "DATA.JSON", None, "[1, 2")
            .await
            .expect("warning");
        assert!(truncated.contains("First syntax error at 1:6: Unexpected end of JSON input."));
    }

    #[tokio::test]
    async fn non_code_extensions_are_not_checked() {
        let StandIn { checker, calls, .. } = stand_in();
        for path in [
            "notes.md",
            "a.txt",
            "Makefile",
            ".json",
            "dir.json/file",
            "a.jsonc",
        ] {
            assert_eq!(
                parse_break_warning(&checker, path, Some(""), "BROKEN {").await,
                None,
                "{path}"
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn already_broken_files_do_not_warn() {
        let StandIn { checker, calls, .. } = stand_in();
        assert_eq!(
            parse_break_warning(&checker, "a.js", Some("BROKEN 1"), "BROKEN 2").await,
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            parse_break_warning(&SyntaxChecker::default(), "a.json", Some("{,"), "{,,").await,
            None
        );
    }

    #[tokio::test]
    async fn script_files_get_no_verdict_without_a_parser() {
        let checker = SyntaxChecker::default();
        assert_eq!(checker.check("a.ts", "let =").await, None);
        assert_eq!(
            parse_break_warning(&checker, "a.ts", Some(""), "let =").await,
            None
        );
    }

    #[tokio::test]
    async fn byte_order_marks_are_not_content() {
        let checker = SyntaxChecker::default();
        // With the mark counted, the new file would fail at offset 0.
        assert_eq!(
            parse_break_warning(&checker, "a.json", None, "\u{feff}{\"a\":1}").await,
            None
        );
        assert_eq!(
            parse_break_warning(&checker, "a.json", Some("\u{feff}{}"), "\u{feff}{\"a\":1}").await,
            None
        );
    }

    #[tokio::test]
    async fn oversized_files_get_no_verdict() {
        let checker = SyntaxChecker::default();
        let oversized = format!("[{}", " ".repeat(SYNTAX_CHECK_MAX_LENGTH));
        assert_eq!(checker.check("a.json", &oversized).await, None);
    }

    #[test]
    fn loaders_follow_the_extension() {
        assert_eq!(ScriptLoader::for_extension("mjs"), Some(ScriptLoader::Js));
        assert_eq!(ScriptLoader::for_extension("cjs"), Some(ScriptLoader::Js));
        assert_eq!(ScriptLoader::for_extension("js"), Some(ScriptLoader::Jsx));
        assert_eq!(ScriptLoader::for_extension("jsx"), Some(ScriptLoader::Jsx));
        assert_eq!(ScriptLoader::for_extension("mts"), Some(ScriptLoader::Ts));
        assert_eq!(ScriptLoader::for_extension("cts"), Some(ScriptLoader::Ts));
        assert_eq!(ScriptLoader::for_extension("tsx"), Some(ScriptLoader::Tsx));
        assert_eq!(ScriptLoader::for_extension("json"), None);
        assert_eq!(extension_of("C:\\src\\App.TSX"), "tsx");
        assert_eq!(extension_of(".eslintrc"), "");
    }

    #[test]
    fn strict_json_offsets() {
        for valid in [
            "0",
            " -0.5e+10 ",
            "\"\\u00E9\\n\"",
            "{\"a\":{\"b\":[]}}",
            "[[],{}]",
            "\"é\"",
        ] {
            assert_eq!(strict_json_error_offset(valid), None, "{valid}");
        }
        for (invalid, offset) in [
            ("", 0),
            ("01", 1),
            ("[1,]", 3),
            ("{\"a\" 1}", 5),
            ("{\"a\":1,}", 7),
            ("\"a\nb\"", 2),
            ("\"\\x\"", 2),
            ("\"\\u12g4\"", 5),
            ("tru", 3),
            ("1 2", 2),
            ("{'a':1}", 1),
            ("[1.]", 3),
            ("[\"é\" x]", 6),
        ] {
            assert_eq!(strict_json_error_offset(invalid), Some(offset), "{invalid}");
        }
        let deep = "[".repeat(100_000);
        assert_eq!(strict_json_error_offset(&deep), Some(deep.len()));
    }

    #[test]
    fn line_and_column_counts_breaks_and_utf16_units() {
        assert_eq!(
            line_and_column("a\r\nb\rc\nd", 7, false),
            TextPosition { line: 4, column: 1 }
        );
        assert_eq!(
            line_and_column("a\r\nb\rc\nd", 8, false),
            TextPosition { line: 4, column: 2 }
        );
        assert_eq!(
            line_and_column("a\r\nb", 2, false),
            TextPosition { line: 1, column: 3 }
        );
        assert_eq!(
            line_and_column("a\u{2028}b", 4, false),
            TextPosition { line: 1, column: 3 }
        );
        assert_eq!(
            line_and_column("a\u{2028}b", 4, true),
            TextPosition { line: 2, column: 1 }
        );
        assert_eq!(
            line_and_column("é😀x", 6, false),
            TextPosition { line: 1, column: 4 }
        );
    }

    #[test]
    fn bun_verdicts_reconcile_positions() {
        assert_eq!(
            bun_verdict(&serde_json::json!({"ok":true}), ""),
            Some(SyntaxVerdict::Ok)
        );
        assert_eq!(bun_verdict(&Value::Null, ""), None);
        let code = "const a = 1;\nconst b = ;\n";
        let broken = serde_json::json!({"ok":false,"message":"Unexpected ;","line":2,"column":11,"offset":23});
        assert_eq!(
            bun_verdict(&broken, code),
            Some(SyntaxVerdict::Broken(SyntaxErrorReport {
                message: "Unexpected ;".into(),
                position: Some(TextPosition {
                    line: 2,
                    column: 11
                }),
            }))
        );
        // An end-of-file error after a final line break keeps Bun's own line and column.
        assert_eq!(
            bun_position("function f() {\n", Some(1), Some(15), Some(15)),
            Some(TextPosition {
                line: 1,
                column: 15
            })
        );
        // Bun's column is one short after a lone CR; the recomputed one stands when the lines agree.
        assert_eq!(
            bun_position("a\rb c", Some(2), Some(2), Some(4)),
            Some(TextPosition { line: 2, column: 3 })
        );
        // An offset inside a character gives Bun's position, and no position at all without one.
        assert_eq!(
            bun_position("é", Some(1), Some(1), Some(1)),
            Some(TextPosition { line: 1, column: 1 })
        );
        assert_eq!(bun_position("x", None, None, None), None);
    }
}
