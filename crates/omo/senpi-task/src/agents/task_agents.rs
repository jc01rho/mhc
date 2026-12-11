//! The canonical merged task-agent set (`agents/task-agents.ts`).

use serde_json::Value;

use super::builtin::{
    BUILTIN_AGENT_DEFAULTS, curated_readonly_agent_names, ulw_reviewer_agent_names,
};
use super::loader::map_omo_config_agents;
use super::types::AgentDefinition;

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
    // omo f5d1502e3c: the reviewer/QA prompts tell the child to read `currentAttemptDir`
    // in a JS eval cell, so their allowlists carry `eval` (first, as upstream lists it) and
    // the prompts route bash through `tool.bash` when the session routes bash through eval.
    // The fork ships no reviewer definitions of its own; the merged (config-owned) ones are
    // the counterpart, so the allow is ensured here at the merge seam.
    for name in ulw_reviewer_agent_names() {
        if let Some((_, definition)) = merged
            .iter_mut()
            .find(|(existing, _)| existing.as_str() == name)
        {
            let tools = definition.tools.get_or_insert_with(Vec::new);
            if !tools
                .iter()
                .any(|rule| rule.pattern == "eval" && rule.allow)
            {
                tools.insert(0, super::types::AgentToolRule::new("eval", true));
            }
            let note = "When the session routes bash through eval, run commands inside a JS eval cell with `await tool.bash({ command: \"...\" })`; otherwise use the direct bash tool.";
            let prompt = definition.prompt.get_or_insert_with(String::new);
            if !prompt.contains("tool.bash") {
                if !prompt.is_empty() && !prompt.ends_with('\n') {
                    prompt.push('\n');
                }
                prompt.push_str(note);
                prompt.push('\n');
            }
        }
    }
    merged
}
