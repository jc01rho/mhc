//! Port of senpi `session-control-method-exclusions.ts` (senpi#6160).
//!
//! The terminal control endpoint's deliberate method-class exclusions: commands its
//! `get_protocol_info` advertises that the shared `RPC_METHOD_CLASS` table does not classify,
//! each with its recorded reason. In this fork there is no shared method-class table on the
//! terminal endpoint (it advertises no `method_classes`), so these records state the relay
//! decision directly: `subscribe` is per-connection feed state a relay refuses as
//! `method_unclassified`; the presenter client records are decided by the delegated gate's
//! `answer` grant (`delegation_not_granted` without it, then the presenter authority admitting
//! only the connection the secret was presented to).

/// senpi `TUI_METHOD_CLASS_EXCLUSIONS`: advertised, unclassified, reason stated.
pub const TUI_METHOD_CLASS_EXCLUSIONS: [(&str, &str); 6] = [
    (
        "subscribe",
        "per-connection feed state, never forwarded on someone else's behalf (the subscribe_sessions rule)",
    ),
    (
        "mcp_presenter_context",
        "presenter client record: decided by the delegated gate's answer grant, not the shared table",
    ),
    (
        "mcp_form_presented",
        "presenter client record: decided by the delegated gate's answer grant, not the shared table",
    ),
    (
        "mcp_form_response",
        "presenter client record: decided by the delegated gate's answer grant, not the shared table",
    ),
    (
        "mcp_form_sync",
        "presenter client record: decided by the delegated gate's answer grant, not the shared table",
    ),
    (
        "mcp_presenter_secret_answer",
        "sealed secret answer: decided by the delegated gate's answer grant, not the shared table; then authorized by the presenter authority only for the connection it was presented to (local presenter or enrolled same-account sealed holder)",
    ),
];

/// Whether `command` carries a deliberate method-class exclusion record.
pub fn is_tui_method_class_exclusion(command: &str) -> bool {
    TUI_METHOD_CLASS_EXCLUSIONS
        .iter()
        .any(|(name, _)| *name == command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_control_commands::TUI_CONTROL_COMMANDS;

    #[test]
    fn every_exclusion_is_advertised_with_a_reason() {
        for (command, reason) in TUI_METHOD_CLASS_EXCLUSIONS {
            assert!(
                TUI_CONTROL_COMMANDS.contains(&command),
                "{command} is no longer advertised; drop its exclusion"
            );
            assert!(!reason.trim().is_empty(), "{command} states its reason");
        }
    }

    #[test]
    fn the_record_names_the_gate_exactly_for_the_frames_it_admits() {
        // senpi#6160 follow-up: a reason says the delegated gate decides it exactly when the
        // gate admits that record under the answer grant. In this fork the admitted set is
        // the presenter frames (terminal-presenter-surface); subscribe stays table-refused.
        for (command, reason) in TUI_METHOD_CLASS_EXCLUSIONS {
            let admitted =
                crate::terminal_presenter_surface::is_terminal_presenter_command(command);
            assert_eq!(
                reason.contains("decided by the delegated gate"),
                admitted,
                "{command}"
            );
        }
    }

    #[test]
    fn every_presenter_frame_is_excluded() {
        for frame in crate::terminal_presenter_surface::TERMINAL_PRESENTER_COMMANDS {
            assert!(is_tui_method_class_exclusion(frame), "{frame}");
        }
        assert!(is_tui_method_class_exclusion("subscribe"));
        assert!(!is_tui_method_class_exclusion("get_protocol_info"));
    }
}
