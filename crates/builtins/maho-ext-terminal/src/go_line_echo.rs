//! Port of `packages/coding-agent/src/core/extensions/builtin/terminal/go-line-echo.ts` (senpi#7120).

/// Drops the echo of a gated command's go-line from the front of its output.
///
/// A gated command's PTY runs a shim that reads one go-line before it execs the command
/// (`tools/spawn.rs`). A native PTY's line discipline echoes that line, and since the command has
/// not run yet, the echo leads the output. The go-line is a random token, so the output can only
/// start with it through that echo: this filter holds output while it is still a prefix of the
/// echo, drops the echo when it is there (with the `\r\n` ONLCR makes of the newline, or a bare
/// `\n`), and passes everything through untouched from the first byte that rules the echo out.
pub struct GoLineEchoFilter {
    echoes: [String; 2],
    held: String,
    settled: bool,
}

impl GoLineEchoFilter {
    pub fn new(go_line: &str) -> Self {
        Self {
            echoes: [format!("{go_line}\r\n"), format!("{go_line}\n")],
            held: String::new(),
            settled: false,
        }
    }

    /// The part of `text` that is output, in order; empty while the front is still undecided.
    pub fn push(&mut self, text: &str) -> String {
        if self.settled {
            return text.to_owned();
        }
        let front = format!("{}{text}", self.held);
        let echo_len = self
            .echoes
            .iter()
            .find(|echo| front.starts_with(echo.as_str()))
            .map(String::len);
        if let Some(echo_len) = echo_len {
            return self.settle(front[echo_len..].to_owned());
        }
        if self.echoes.iter().any(|echo| echo.starts_with(&front)) {
            self.held = front;
            return String::new();
        }
        self.settle(front)
    }

    /// Whatever is still held, once no more output can follow.
    pub fn flush(&mut self) -> String {
        let held = std::mem::take(&mut self.held);
        self.settle(held)
    }

    fn settle(&mut self, output: String) -> String {
        self.settled = true;
        self.held.clear();
        output
    }
}

#[cfg(test)]
mod tests {
    use super::GoLineEchoFilter;

    const GO_LINE: &str = "~senpi-go-0123456789abcdef";

    fn run(chunks: &[&str]) -> String {
        let mut filter = GoLineEchoFilter::new(GO_LINE);
        let mut out: String = chunks.iter().map(|chunk| filter.push(chunk)).collect();
        out.push_str(&filter.flush());
        out
    }

    #[test]
    fn a_gated_commands_go_line_echo_never_reaches_its_output_however_the_pty_splits_the_bytes() {
        let echo_and_output = format!("{GO_LINE}\r\nOUT\r\n");
        let split_tail = "go-0123456789abcdef\r".to_owned();
        let bare_newline = format!("{GO_LINE}\nOUT");
        let no_echo_tail = format!("{GO_LINE}\r\n");
        let no_echo_expected = format!("OUT\r\n{GO_LINE}\r\n");
        for (name, chunks, expected) in [
            (
                "echo and output in one chunk",
                vec![echo_and_output.as_str()],
                "OUT\r\n".to_owned(),
            ),
            (
                "echo split across chunks",
                vec!["~senpi-", split_tail.as_str(), "\nOUT"],
                "OUT".to_owned(),
            ),
            (
                "echo with a bare newline",
                vec![bare_newline.as_str()],
                "OUT".to_owned(),
            ),
            (
                "no echo (echo was already off)",
                vec!["OUT\r\n", no_echo_tail.as_str()],
                no_echo_expected,
            ),
            (
                "output that only starts like the go-line",
                vec!["~senpi-", "gone\r\n"],
                "~senpi-gone\r\n".to_owned(),
            ),
            (
                "a session that ends while undecided",
                vec!["~senpi"],
                "~senpi".to_owned(),
            ),
        ] {
            assert_eq!(run(&chunks), expected, "{name}");
        }
    }
}
