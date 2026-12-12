//! Port of senpi `modes/interactive/terminal-presenter-surface.ts` (the command list only).
//!
//! The MCP presenter frames a terminal with a presenter surface serves on its control endpoint
//! (senpi#5782): `get_protocol_info` advertises them only when the endpoint has such a surface,
//! that is when MCP presenter enforcement is on. The frames themselves are answered by the
//! presenter's authority, not by the terminal's own command dispatch.

/// The presenter frames (`TERMINAL_PRESENTER_COMMANDS` in senpi).
pub const TERMINAL_PRESENTER_COMMANDS: [&str; 5] = [
    "mcp_presenter_context",
    "mcp_form_presented",
    "mcp_form_response",
    "mcp_form_sync",
    "mcp_presenter_secret_answer",
];

/// Whether `command` is one of the presenter frames.
pub fn is_terminal_presenter_command(command: &str) -> bool {
    TERMINAL_PRESENTER_COMMANDS.contains(&command)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presenter_frames_are_the_five_wire_records() {
        assert_eq!(TERMINAL_PRESENTER_COMMANDS.len(), 5);
        for frame in [
            "mcp_presenter_context",
            "mcp_form_presented",
            "mcp_form_response",
            "mcp_form_sync",
            "mcp_presenter_secret_answer",
        ] {
            assert!(is_terminal_presenter_command(frame), "{frame}");
        }
        assert!(!is_terminal_presenter_command("get_protocol_info"));
        assert!(!is_terminal_presenter_command("open_session"));
    }
}
