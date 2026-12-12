//! Port of senpi packages/coding-agent/src/core/extensions/builtin/hooks/untrusted-project-notice.ts, with the
//! `withoutUntrustedProjectHandlers` filter of hook-state-cache.ts (senpi `e4a8434643`).

use std::path::Path;

use crate::types::{ExecutableHookHandler, HookSourceScope, ParsedHookConfig};

/// The handlers an untrusted folder may run: none of its own. Project-scope handlers are dropped (diagnostics kept) and
/// returned as held back, so no hook trust entry, global or project, can vouch for a hook the folder's trust decision
/// has not allowed.
pub fn without_untrusted_project_handlers(
    parsed: ParsedHookConfig,
    project_trusted: bool,
) -> (ParsedHookConfig, Vec<ExecutableHookHandler>) {
    if project_trusted {
        return (parsed, Vec::new());
    }
    let ParsedHookConfig {
        executable_handlers,
        diagnostics,
    } = parsed;
    let (held_back, kept): (Vec<_>, Vec<_>) = executable_handlers
        .into_iter()
        .partition(|handler| handler.source.scope == HookSourceScope::Project);
    (
        ParsedHookConfig {
            executable_handlers: kept,
            diagnostics,
        },
        held_back,
    )
}

/// The one line that tells the person why their project hooks did not run (senpi#8324): an untrusted project's hooks
/// never run, and saying nothing made a skipped hook look like a broken one. `None` when nothing was held back.
pub(crate) fn untrusted_project_hooks_notice(
    handlers: &[ExecutableHookHandler],
    cwd: &Path,
    project_trusted: bool,
) -> Option<String> {
    if project_trusted {
        return None;
    }
    let mut sources: Vec<&str> = Vec::new();
    for handler in handlers {
        let source = handler.source.source_path.as_str();
        if handler.source.scope == HookSourceScope::Project && !sources.contains(&source) {
            sources.push(source);
        }
    }
    if sources.is_empty() {
        return None;
    }
    let named = sources
        .iter()
        .map(|source| {
            if source.starts_with('<') {
                (*source).to_owned()
            } else {
                Path::new(source).strip_prefix(cwd).map_or_else(
                    |_| (*source).to_owned(),
                    |relative| relative.display().to_string(),
                )
            }
        })
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "Project hooks in {named} did not run: this project is not trusted. Trust it with /trust (or start with --approve) to run them."
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::parse_hook_config;
    use crate::types::{HookDiscoveryTiming, HookSourceMetadata};
    use serde_json::json;

    fn parsed(scope: HookSourceScope, source_path: &str) -> ParsedHookConfig {
        parse_hook_config(
            &json!({"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"echo pre"}]}]}}),
            &HookSourceMetadata {
                scope,
                source_path: source_path.to_owned(),
                display_order: 1,
                discovered_at: HookDiscoveryTiming::PreSession,
                plugin_root: None,
                manifest_path: None,
                plugin_env: None,
            },
        )
    }

    fn merged(parts: Vec<ParsedHookConfig>) -> ParsedHookConfig {
        let mut all = ParsedHookConfig::default();
        for part in parts {
            all.executable_handlers.extend(part.executable_handlers);
            all.diagnostics.extend(part.diagnostics);
        }
        all
    }

    #[test]
    fn an_untrusted_folder_runs_none_of_its_own_handlers_and_names_them() {
        let config = merged(vec![
            parsed(HookSourceScope::Global, "/home/agent/hooks.json"),
            parsed(HookSourceScope::Project, "/repo/.omo/hooks.json"),
        ]);
        let (kept, held_back) = without_untrusted_project_handlers(config, false);
        assert_eq!(kept.executable_handlers.len(), 1);
        assert_eq!(
            kept.executable_handlers[0].source.scope,
            HookSourceScope::Global
        );
        assert_eq!(held_back.len(), 1);
        assert_eq!(
            untrusted_project_hooks_notice(&held_back, Path::new("/repo"), false).as_deref(),
            Some(
                "Project hooks in .omo/hooks.json did not run: this project is not trusted. Trust it with /trust (or start with --approve) to run them."
            )
        );
    }

    #[test]
    fn a_trusted_folder_keeps_its_handlers_and_says_nothing() {
        let config = merged(vec![parsed(
            HookSourceScope::Project,
            "/repo/.omo/hooks.json",
        )]);
        let (kept, held_back) = without_untrusted_project_handlers(config, true);
        assert_eq!(kept.executable_handlers.len(), 1);
        assert!(held_back.is_empty());
        assert_eq!(
            untrusted_project_hooks_notice(&kept.executable_handlers, Path::new("/repo"), true),
            None
        );
    }

    #[test]
    fn nothing_held_back_says_nothing() {
        assert_eq!(
            untrusted_project_hooks_notice(&[], Path::new("/repo"), false),
            None
        );
    }
}
