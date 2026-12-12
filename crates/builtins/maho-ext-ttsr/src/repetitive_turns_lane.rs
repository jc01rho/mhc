use crate::detectors::repetitive_turns::{
    REPETITIVE_TURNS_RULE_NAME, RepetitiveTurnsState, create_repetitive_turns_state,
    record_turn_text,
};
use serde_json::Value;
use std::collections::BTreeSet;
pub fn collect_assistant_text(content: &Value) -> Option<String> {
    let text = content
        .as_array()?
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<String>();
    (!text.is_empty()).then_some(text)
}
pub fn read_persisted_assistant_texts(entries: &[Value]) -> Vec<String> {
    let mut texts: Vec<String> = Vec::new();
    for entry in entries {
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else {
            continue;
        };
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let stop_reason = message.get("stopReason").and_then(Value::as_str);
        if stop_reason == Some("aborted") || stop_reason == Some("error") {
            continue;
        }
        let content = message.get("content");
        let has_tool_call = content.and_then(Value::as_array).is_some_and(|blocks| {
            blocks
                .iter()
                .any(|block| block.get("type").and_then(Value::as_str) == Some("toolCall"))
        });
        if has_tool_call {
            texts.clear();
            continue;
        }
        if let Some(text) = content.and_then(collect_assistant_text) {
            texts.push(text);
        }
    }
    if texts.len() > 8 {
        texts.drain(..texts.len() - 8);
    }
    texts
}
/// Compares each completed text-only reply with the previous one. The rule is for a model that repeats its status
/// instead of acting, so a reply that calls a tool resets the comparison: summaries separated by real work are
/// progress reports, however similar their format (senpi#4537). The verdict comes after the reply has completed;
/// the lane never cuts a reply off mid-stream.
pub struct RepetitiveTurnsLane {
    state: RepetitiveTurnsState,
    enabled: bool,
}
impl Default for RepetitiveTurnsLane {
    fn default() -> Self {
        Self {
            state: create_repetitive_turns_state(),
            enabled: true,
        }
    }
}
impl RepetitiveTurnsLane {
    pub fn configure(&mut self, disabled_rules: &BTreeSet<String>) {
        self.enabled = !disabled_rules.contains(REPETITIVE_TURNS_RULE_NAME);
    }
    pub fn reset_session(&mut self) {
        self.state = create_repetitive_turns_state();
    }
    pub fn restore_from_history(&mut self, texts: &[String]) {
        for text in texts {
            record_turn_text(&mut self.state, text);
        }
    }
    /// A reply that called a tool: the agent acted, so the comparison starts over.
    pub fn note_tool_work(&mut self) {
        self.state = create_repetitive_turns_state();
    }
    // SAFETY-DIVERGENCE(senpi ttsr/repetitive-turns-lane.ts): upstream's `completeTurn` fires on a single
    // near-duplicate pair; the rule text names a run of consecutive replies, so the detector's streak bound
    // decides here, once per streak (it latches until a differing reply).
    /// Records a completed text-only reply; true when it completes the streak of near-duplicate replies with no tool
    /// work between them.
    pub fn complete_turn(&mut self, text: &str) -> bool {
        let verdict = record_turn_text(&mut self.state, text);
        self.enabled && verdict.is_some()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    const TEXT: &str = "The current matrix is progressing through the native integration checks while the remaining jobs continue running.";
    fn firing_turn(lane: &mut RepetitiveTurnsLane, turns: usize) -> Option<usize> {
        (1..=turns).find(|_| lane.complete_turn(TEXT))
    }
    /// senpi#4537: the verdict comes after a completed reply; repeated status replies eventually fire, once.
    #[test]
    fn consecutive_text_only_replies_fire_once_per_streak() {
        let mut lane = RepetitiveTurnsLane::default();
        let first = firing_turn(&mut lane, 6).expect("a streak of identical replies fires");
        assert!(first >= 2, "a single reply never fires: {first}");
        assert!(
            !lane.complete_turn(TEXT),
            "the same streak is not fired twice"
        );
    }
    /// senpi#4537: summaries separated by real tool work are progress reports, however similar.
    #[test]
    fn a_reply_that_called_a_tool_resets_the_comparison() {
        let mut lane = RepetitiveTurnsLane::default();
        for _ in 0..12 {
            assert!(!lane.complete_turn(TEXT));
            lane.note_tool_work();
        }
    }
    #[test]
    fn a_disabled_rule_never_fires() {
        let mut lane = RepetitiveTurnsLane::default();
        lane.configure(&BTreeSet::from([REPETITIVE_TURNS_RULE_NAME.into()]));
        assert_eq!(firing_turn(&mut lane, 8), None);
    }
    #[test]
    fn reset_session_forgets_prior_turns() {
        let mut lane = RepetitiveTurnsLane::default();
        assert!(!lane.complete_turn(TEXT));
        lane.reset_session();
        assert!(!lane.complete_turn(TEXT), "a reset session starts over");
    }
    #[test]
    fn restored_history_counts_toward_the_streak_without_firing() {
        let mut lane = RepetitiveTurnsLane::default();
        lane.restore_from_history(&vec![TEXT.to_owned(); 3]);
        assert!(
            !lane.complete_turn(TEXT),
            "restoring history latches the streak instead of firing"
        );
    }
    #[test]
    fn persisted_history_drops_aborted_and_errored_text_but_keeps_earlier_history() {
        let entries = vec![
            serde_json::json!({"type":"message","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"kept"}]}}),
            serde_json::json!({"type":"message","message":{"role":"assistant","stopReason":"aborted","content":[{"type":"text","text":"cut"}]}}),
            serde_json::json!({"type":"message","message":{"role":"assistant","stopReason":"error","content":[{"type":"text","text":"boom"},{"type":"toolCall","name":"z"}]}}),
        ];
        assert_eq!(read_persisted_assistant_texts(&entries), vec!["kept"]);
    }
    #[test]
    fn persisted_history_skips_aborted_replies_and_resets_at_tool_work() {
        let entries = vec![
            serde_json::json!({"type":"message","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"before"}]}}),
            serde_json::json!({"type":"message","message":{"role":"assistant","stopReason":"aborted","content":[{"type":"toolCall","name":"x"}]}}),
            serde_json::json!({"type":"message","message":{"role":"assistant","stopReason":"toolUse","content":[{"type":"toolCall","name":"y"}]}}),
            serde_json::json!({"type":"message","message":{"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"after"}]}}),
        ];
        assert_eq!(read_persisted_assistant_texts(&entries), vec!["after"]);
    }
    #[test]
    fn persisted_history_retains_last_eight_assistant_texts() {
        let entries=(0..10).map(|i| serde_json::json!({"type":"message","message":{"role":"assistant","content":[{"type":"text","text":i.to_string()}]}})).collect::<Vec<_>>();
        let result = read_persisted_assistant_texts(&entries);
        assert_eq!(result.len(), 8);
        assert_eq!(result[0], "2");
        assert_eq!(result[7], "9");
    }
    #[test]
    fn text_collection_concatenates_without_separator() {
        let content = serde_json::json!([{"type":"text","text":"one"},{"type":"thinking","thinking":"ignore"},{"type":"text","text":"two"}]);
        let result = collect_assistant_text(&content);
        assert_eq!(result.as_deref(), Some("onetwo"));
    }
}
