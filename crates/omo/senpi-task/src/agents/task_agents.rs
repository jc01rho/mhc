//! The canonical merged task-agent set (`agents/task-agents.ts`).

use serde_json::Value;

use super::builtin::{
    BUILTIN_AGENT_DEFAULTS, curated_readonly_agent_names, ulw_reviewer_agent_names,
};
use super::loader::map_omo_config_agents;
use super::tools::resolve_tool_rule;
use super::types::{AgentDefinition, AgentToolRule};

const EVAL_BASH_NOTE: &str = "When the session routes bash through eval, run commands inside a JS eval cell with `await tool.bash({ command: \"...\" })`; otherwise use the direct bash tool.";

/// The agents a task spawn can address: the builtins overlaid with omo.json `agents`, the curated
/// read-only agents and the ulw reviewers pinned in-process. `omo doctor --models` reads the same set.
pub fn resolve_task_agents(config: &Value) -> Vec<(String, AgentDefinition)> {
    let mut merged: Vec<(String, AgentDefinition)> = BUILTIN_AGENT_DEFAULTS
        .iter()
        .map(|definition| (definition.name.clone(), definition.clone()))
        .collect();
    for (name, definition) in map_omo_config_agents(config) {
        match merged.iter().position(|(existing, _)| existing == &name) {
            Some(index) => {
                let base = merged[index].1.clone();
                merged[index].1 = base.overlaid_with(definition);
            }
            None => merged.push((name, definition)),
        }
    }
    for name in curated_readonly_agent_names()
        .into_iter()
        .chain(ulw_reviewer_agent_names())
    {
        if let Some((_, definition)) = merged
            .iter_mut()
            .find(|(existing, _)| existing.as_str() == name)
        {
            definition.execution_mode = Some("in-process".to_string());
        }
    }
    // omo f5d1502e3c: the reviewer/QA prompts tell the child to read `currentAttemptDir` in a JS
    // eval cell, so an allowlist that names its tools carries `eval` (first, as upstream lists
    // it) and the prompt says to reach bash through `tool.bash` when bash is routed via eval.
    // The fork ships no reviewer definitions of its own; the merged (config-owned) ones are the
    // counterpart, so the allow is ensured here at the merge seam. Only what is configured is
    // touched: no allowlist (`None`, every tool) and no prompt (`None`, the default prompt) keep
    // their meaning, and an explicit rule that already decides `eval` (a deny included) wins.
    for name in ulw_reviewer_agent_names() {
        if let Some((_, definition)) = merged
            .iter_mut()
            .find(|(existing, _)| existing.as_str() == name)
        {
            if let Some(tools) = definition.tools.as_mut()
                && resolve_tool_rule(tools, "eval").is_none()
            {
                tools.insert(0, AgentToolRule::new("eval", true));
            }
            // The note tells the child to route bash through eval, so it is only worth adding
            // when eval is not explicitly denied for this reviewer.
            let eval_denied = definition
                .tools
                .as_deref()
                .is_some_and(|tools| resolve_tool_rule(tools, "eval") == Some(false));
            // An empty prompt is left empty: it may stand for "use the default prompt", which a
            // lone note must not replace.
            if !eval_denied
                && let Some(prompt) = definition.prompt.as_mut()
                && !prompt.is_empty()
                && !prompt.contains("tool.bash")
            {
                if !prompt.ends_with('\n') {
                    prompt.push('\n');
                }
                prompt.push_str(EVAL_BASH_NOTE);
                prompt.push('\n');
            }
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REVIEWER: &str = "omo-native-code-reviewer";

    fn reviewer(config: Value) -> AgentDefinition {
        resolve_task_agents(&json!({ "agents": { REVIEWER: config } }))
            .into_iter()
            .find(|(name, _)| name == REVIEWER)
            .map(|(_, definition)| definition)
            .expect("reviewer")
    }

    #[test]
    fn an_unconfigured_allowlist_and_prompt_keep_their_default_meaning() {
        let definition = reviewer(json!({ "model": "openai/gpt-6.2-astra" }));
        assert_eq!(definition.tools, None);
        assert_eq!(definition.prompt, None);
    }

    #[test]
    fn a_configured_allowlist_gains_eval_first_and_the_prompt_gains_the_bash_note() {
        let definition = reviewer(json!({
            "tools": ["read", "grep"],
            "prompt": "Review the diff."
        }));
        assert_eq!(
            definition.tools,
            Some(vec![
                AgentToolRule::new("eval", true),
                AgentToolRule::new("read", true),
                AgentToolRule::new("grep", true),
            ])
        );
        assert_eq!(
            definition.prompt.as_deref(),
            Some(format!("Review the diff.\n{EVAL_BASH_NOTE}\n").as_str())
        );
    }

    #[test]
    fn an_explicit_eval_rule_is_never_overridden() {
        let denied = reviewer(json!({ "tools": ["read", "!eval"] }));
        assert_eq!(
            denied.tools,
            Some(vec![
                AgentToolRule::new("read", true),
                AgentToolRule::new("eval", false),
            ])
        );
        let wildcard = reviewer(json!({ "tools": { "*": "deny", "read": "allow" } }));
        assert_eq!(
            resolve_tool_rule(wildcard.tools.as_deref().unwrap_or_default(), "eval"),
            Some(false)
        );
        let allowed = reviewer(json!({ "tools": ["eval", "read"] }));
        assert_eq!(
            allowed.tools,
            Some(vec![
                AgentToolRule::new("eval", true),
                AgentToolRule::new("read", true),
            ])
        );
    }

    #[test]
    fn a_denied_eval_is_not_told_to_use_it() {
        let definition = reviewer(json!({
            "tools": ["read", "!eval"],
            "prompt": "Review the diff."
        }));
        assert_eq!(
            definition.prompt.as_deref(),
            Some("Review the diff."),
            "the tool.bash note must not promise a tool an explicit deny removed"
        );
    }

    #[test]
    fn an_empty_prompt_is_left_empty() {
        let definition = reviewer(json!({ "tools": ["read"], "prompt": "" }));
        assert_eq!(definition.prompt.as_deref(), Some(""));
    }

    #[test]
    fn a_prompt_that_already_routes_bash_is_left_as_is() {
        let definition = reviewer(json!({ "prompt": "Use tool.bash for commands." }));
        assert_eq!(
            definition.prompt.as_deref(),
            Some("Use tool.bash for commands.")
        );
    }
}
