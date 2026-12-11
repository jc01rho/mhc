//! Config apply guidance by session surface (omo fa01619240, #10021).
//!
//! How an omo config edit takes effect differs by surface, and the model
//! has no other way to know which one that is. Without this it suggests
//! the terminal UI's `/reload` in the desktop app, where no slash command
//! exists. Appended on `before_agent_start` (preview-safe), once per prompt.

use maho_ext_api::{ExtensionMode, PromptSurface};

pub const APPLY_GUIDANCE_HEADING: &str = "## Applying omo config changes";

const HOT_RELOAD: &str = "Saved edits to omo config (omo.json / omo.jsonc: categories, agents, model profiles) hot-reload by themselves once this session is idle with no subagent or DAG run in flight. Tasks started with the `task` tool after that reload use the new settings; a task already running keeps the model it started with.";
const NO_TERMINAL_COMMANDS: &str = "has no slash commands and no terminal keyboard shortcuts, so never tell the user to type a command or press a key from the senpi terminal UI.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigApplySurface {
    TerminalUi,
    App,
    RpcClient,
    OneShot,
}

/// `mode` is the session's extension mode; `surface` is the prompt surface
/// (`app`/`chat` mean the OmO app). Unknown modes leave the prompt alone —
/// in this typed port every `ExtensionMode` is known, so `None` is only the
/// defensive default for future variants.
pub const fn resolve_surface(
    mode: ExtensionMode,
    surface: PromptSurface,
) -> Option<ConfigApplySurface> {
    // The prompt surface decides first (omo fa01619240): an OmO app/chat
    // session must never be told to type the terminal UI's /reload, even
    // when the host reports the session through the Tui mode. Upstream's
    // resolveSurface checks the surface before the mode for the same reason.
    if matches!(surface, PromptSurface::App | PromptSurface::Chat) {
        return Some(ConfigApplySurface::App);
    }
    match mode {
        ExtensionMode::Tui => Some(ConfigApplySurface::TerminalUi),
        ExtensionMode::Rpc => Some(ConfigApplySurface::RpcClient),
        ExtensionMode::Print | ExtensionMode::Json => Some(ConfigApplySurface::OneShot),
    }
}

pub fn guidance(surface: ConfigApplySurface) -> String {
    match surface {
        ConfigApplySurface::TerminalUi => {
            format!(
                "This session runs in the senpi terminal UI. {HOT_RELOAD} To apply a change sooner, the user can run /reload."
            )
        }
        ConfigApplySurface::App => {
            format!(
                "This session runs in the OmO app, which {NO_TERMINAL_COMMANDS} {HOT_RELOAD} The user needs no other step; the app's \"Reload runtime settings\" control only re-reads the values it displays. To use a changed per-task model, start a new task (or a new thread) after the reload instead of resuming one that already ran."
            )
        }
        ConfigApplySurface::RpcClient => {
            format!(
                "This session is driven by an RPC client, which {NO_TERMINAL_COMMANDS} {HOT_RELOAD} A client that needs the change at once opens a new session."
            )
        }
        ConfigApplySurface::OneShot => {
            format!(
                "This is a one-shot run, which {NO_TERMINAL_COMMANDS} It reads omo config once when it starts, so a config change applies to the next run."
            )
        }
    }
}

/// Append the guidance section, or `None` when the prompt already carries it.
pub fn append_config_apply_guidance(
    system_prompt: &str,
    mode: ExtensionMode,
    surface: PromptSurface,
) -> Option<String> {
    if system_prompt.contains(APPLY_GUIDANCE_HEADING) {
        return None;
    }
    let surface = resolve_surface(mode, surface)?;
    Some(format!(
        "{system_prompt}\n\n{APPLY_GUIDANCE_HEADING}\n\n{}",
        guidance(surface)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_surface_never_names_reload_and_names_new_task() {
        let prompt = append_config_apply_guidance("BASE", ExtensionMode::Rpc, PromptSurface::App)
            .expect("guidance");
        assert!(prompt.starts_with("BASE"));
        assert!(!prompt.contains("/reload"));
        assert!(prompt.contains("`task`"));
    }

    #[test]
    fn terminal_ui_still_offers_reload() {
        let prompt =
            append_config_apply_guidance("BASE", ExtensionMode::Tui, PromptSurface::Terminal)
                .expect("guidance");
        assert!(prompt.contains("/reload"));
    }

    #[test]
    fn rpc_client_and_one_shot_name_no_reload_command() {
        for (mode, surface) in [
            (ExtensionMode::Rpc, PromptSurface::Terminal),
            (ExtensionMode::Print, PromptSurface::Terminal),
            (ExtensionMode::Json, PromptSurface::Terminal),
        ] {
            let prompt = append_config_apply_guidance("BASE", mode, surface).expect("guidance");
            assert!(prompt.starts_with("BASE"));
            assert!(!prompt.contains("/reload"), "{prompt}");
        }
    }

    #[test]
    fn chat_surface_is_the_app() {
        let prompt = append_config_apply_guidance("BASE", ExtensionMode::Rpc, PromptSurface::Chat)
            .expect("guidance");
        assert!(prompt.contains("OmO app"));
        assert!(!prompt.contains("/reload"));
    }

    #[test]
    fn already_present_guidance_is_not_duplicated() {
        let once =
            append_config_apply_guidance("BASE", ExtensionMode::Tui, PromptSurface::Terminal)
                .expect("guidance");
        assert!(
            append_config_apply_guidance(&once, ExtensionMode::Tui, PromptSurface::Terminal)
                .is_none()
        );
    }
}
