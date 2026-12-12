//! The finished handoff blocks of an assistant message's visible text parts (senpi#4077).
//! The block parsing itself lives with the fold that renders it; this reads the same blocks back from a
//! stored or streamed reply so the JSON and RPC records can carry them as `handoffs`.
use maho_ai::types::{AssistantMessage, ContentBlock, TextAudience};

/// One block; a slot the block leaves empty is absent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffBlock {
    /// `claude`: `Ask:` [`wanted:`] `For you:` `Now:` `Next:`; `gpt`: an outcome sentence, then
    /// `You need:` `Now:` `Next:`.
    pub shape: HandoffShape,
    /// The block exactly as written (one trimmed paragraph), shown when the fold is open.
    pub block: String,
    pub ask: Option<String>,
    pub wanted: Option<String>,
    pub for_you: Option<String>,
    /// GPT shape: the sentence before `You need:`.
    pub outcome: Option<String>,
    pub you_need: Option<String>,
    /// What the reader needs, kept as answer text while the block is folded.
    pub answer: Option<String>,
    pub now: Option<String>,
    pub next: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandoffShape {
    Claude,
    Gpt,
}

/// A block found in an assistant message, with the index of the text part that holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageHandoffBlock {
    pub block: HandoffBlock,
    pub content_index: usize,
}

use maho_interactive::components::handoff_fold::{
    AssistantTextSegment, HandoffSegment, split_handoff_blocks,
};

fn from_segment(segment: HandoffSegment) -> HandoffBlock {
    let shape = if segment.for_you.is_some() || segment.ask.is_some() || segment.wanted.is_some() {
        HandoffShape::Claude
    } else {
        HandoffShape::Gpt
    };
    HandoffBlock {
        shape,
        block: segment.block,
        ask: segment.ask,
        wanted: segment.wanted,
        for_you: segment.for_you,
        outcome: segment.outcome,
        you_need: segment.you_need,
        answer: segment.answer,
        now: segment.now,
        next: segment.next,
    }
}

/// The finished handoff blocks of an assistant message's visible text parts, in order; empty when it has none.
/// Model-only text never holds one a reader sees, so it is skipped (senpi#4077).
pub fn find_handoff_blocks(message: &AssistantMessage) -> Vec<MessageHandoffBlock> {
    let mut blocks = Vec::new();
    for (content_index, part) in message.content.iter().enumerate() {
        let ContentBlock::Text(text) = part else {
            continue;
        };
        if text.audience == Some(TextAudience::Model) {
            continue;
        }
        for segment in split_handoff_blocks(text.text.trim()) {
            if let AssistantTextSegment::Handoff(segment) = segment {
                blocks.push(MessageHandoffBlock {
                    block: from_segment(segment),
                    content_index,
                });
            }
        }
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use maho_ai::types::{ContentBlock, TextContent};

    fn assistant(parts: Vec<ContentBlock>) -> AssistantMessage {
        serde_json::from_value(serde_json::json!({
            "role": "assistant",
            "content": parts,
            "api": "openai-completions",
            "provider": "test",
            "model": "test",
            "usage": {"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"totalTokens":0,"cost":{"input":0,"output":0,"cacheRead":0,"cacheWrite":0,"total":0}},
            "stopReason": "stop",
            "timestamp": 0
        }))
        .expect("assistant fixture")
    }
    /// senpi#4077: the reply's handoff blocks are found by content index; model-only text never holds one.
    #[test]
    fn find_handoff_blocks_carries_the_claude_slots_and_skips_model_text() {
        let block = "Ask: fix it - wanted: fixed. For you: done. Now: a. Next: b.";
        let message = assistant(vec![
            ContentBlock::Text(TextContent {
                text: block.into(),
                audience: Some(TextAudience::Model),
                ..Default::default()
            }),
            ContentBlock::Text(TextContent {
                text: format!("intro\n\n{block}"),
                ..Default::default()
            }),
        ]);
        let blocks = find_handoff_blocks(&message);
        assert_eq!(blocks.len(), 1);
        assert_eq!(blocks[0].content_index, 1);
        assert_eq!(blocks[0].block.shape, HandoffShape::Claude);
        assert_eq!(blocks[0].block.ask.as_deref(), Some("fix it"));
        assert_eq!(blocks[0].block.wanted.as_deref(), Some("fixed."));
        assert_eq!(blocks[0].block.for_you.as_deref(), Some("done."));
        assert_eq!(blocks[0].block.answer.as_deref(), Some("done."));
    }
}
