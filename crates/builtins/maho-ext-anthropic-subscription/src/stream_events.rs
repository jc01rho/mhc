use maho_ai::{
    model::Model,
    types::{
        AssistantMessage, AssistantMessageEvent as Event, ContentBlock, TextContent,
        ThinkingContent, ToolCall,
    },
};
use serde_json::Value;
use std::collections::BTreeMap;

/// Diagnostic on the assistant message when one query streamed more than one Anthropic response.
pub const RESPONSE_RESTART_DIAGNOSTIC: &str = "claude_sdk_oauth_response_restart";

/// The Anthropic responses one query streamed. Claude Code runs a second response inside the same query when the
/// first stops at its output cap (its output-limit recovery appends a nudge and queries again) and when it retries a
/// failed request; each response numbers its content blocks from zero and reports usage from zero.
#[derive(Debug, Default)]
pub struct SdkResponseTracker {
    pub count: usize,
}

pub struct StreamEventContext {
    pub model: Model,
    pub output: AssistantMessage,
    pub custom_tool_name_to_pi: BTreeMap<String, String>,
    indices: Vec<Option<u64>>,
    partial_json: BTreeMap<usize, String>,
    /// Responses streamed by one query; kept across attempts, reset with the mapper (senpi stream.ts).
    pub responses: SdkResponseTracker,
}
impl StreamEventContext {
    pub fn new(model: Model, now: i64, custom: BTreeMap<String, String>) -> Self {
        Self {
            output: crate::stream_protocol::empty_output(&model, now),
            model,
            custom_tool_name_to_pi: custom,
            indices: Vec::new(),
            partial_json: BTreeMap::new(),
            responses: SdkResponseTracker::default(),
        }
    }
    /// Turn identity: the first non-empty Anthropic message id wins on every lane.
    pub fn note_response_id(&mut self, id: Option<&str>) {
        if self.output.response_id.is_none() {
            self.output.response_id = id.filter(|id| !id.is_empty()).map(str::to_owned);
        }
    }
    /// senpi `onAttemptStart` (senpi#4152): a retried attempt owns its own response id and usage, so the
    /// previous attempt's identity never outlives it.
    pub fn begin_attempt(&mut self) {
        self.output.response_id = None;
        self.output.usage = maho_ai::types::Usage::default();
        self.indices.clear();
        self.partial_json.clear();
    }
    /// Ends every block the SDK left open, oldest first, and returns how many. The provider's own event protocol
    /// must stay sequential (one open block, indices that only grow): the text-tool-call recovery middleware ends the
    /// turn with "Invalid assistant content event order" otherwise. The SDK breaks that protocol when Claude Code
    /// restarts a response inside the query (its output-limit continuation, a retried request) or re-emits a block:
    /// the next `content_block_start` arrives without the open block's stop.
    fn close_open_blocks(&mut self) -> usize {
        let open: Vec<usize> = self
            .indices
            .iter()
            .enumerate()
            .filter_map(|(position, index)| index.map(|_| position))
            .collect();
        let mut closed = 0;
        for position in open {
            if self.apply_stream_event(&serde_json::json!({"type": "content_block_stop", "index": self.indices[position].expect("open block")})).is_some() || true {
                closed += 1;
            }
        }
        closed
    }
    fn start_response(&mut self, event: &Value) {
        self.responses.count += 1;
        if self.responses.count > 1 {
            // A later response continues the same assistant message: its blocks append after the earlier ones
            // (openBlock numbers them by position); its usage counts from zero again (the request-start scope
            // resets the per-request counters; the SDK's terminal result.usage restores the cumulative billing).
            let closed_blocks = self.close_open_blocks();
            self.output.diagnostics.get_or_insert_with(Vec::new).push(
                maho_ai::utils::diagnostics::AssistantMessageDiagnostic {
                    kind: RESPONSE_RESTART_DIAGNOSTIC.into(),
                    timestamp: maho_ai::utils::diagnostics::now_ms(),
                    error: None,
                    details: Some(serde_json::Map::from_iter([
                        ("response".into(), serde_json::json!(self.responses.count)),
                        ("closedBlocks".into(), serde_json::json!(closed_blocks)),
                        (
                            "previousStopReason".into(),
                            match self.output.stop_reason {
                                maho_ai::types::StopReason::Pending => serde_json::Value::Null,
                                reason => reason.as_str().into(),
                            },
                        ),
                    ])),
                },
            );
        }
        // Turn identity (oh-my-openagent#10547): the first response's `message.id` wins on every lane, so both
        // lanes always record the same id.
        self.note_response_id(event["message"]["id"].as_str());
        crate::stream_protocol::update_usage(
            &self.model,
            &mut self.output,
            &event["message"]["usage"],
            crate::stream_protocol::UsageScope::RequestStart,
        );
    }
    pub fn apply_stream_event(&mut self, event: &Value) -> Option<Event> {
        match event["type"].as_str() {
            Some("message_start") => {
                self.start_response(event);
                None
            }
            Some("message_delta") => {
                self.output.stop_reason =
                    crate::stream_protocol::map_stop_reason(event["delta"]["stop_reason"].as_str());
                crate::stream_protocol::update_usage(
                    &self.model,
                    &mut self.output,
                    &event["usage"],
                    crate::stream_protocol::UsageScope::RequestDelta,
                );
                None
            }
            Some("content_block_start") => {
                self.close_open_blocks();
                let block = &event["content_block"];
                let index = self.output.content.len();
                let content = match block["type"].as_str() {
                    Some("text") => ContentBlock::Text(TextContent::default()),
                    Some("thinking") => ContentBlock::Thinking(ThinkingContent {
                        thinking_signature: Some(String::new()),
                        ..Default::default()
                    }),
                    Some("tool_use") => {
                        self.partial_json.insert(index, String::new());
                        ContentBlock::ToolCall(ToolCall {
                            id: block["id"].as_str()?.into(),
                            name: crate::tools::map_sdk_tool_name(
                                block["name"].as_str()?,
                                &self.custom_tool_name_to_pi,
                            ),
                            arguments: block["input"].as_object().cloned().unwrap_or_default(),
                            ..Default::default()
                        })
                    }
                    _ => return None,
                };
                let kind = content.type_name();
                self.output.content.push(content.clone());
                self.indices.push(event["index"].as_u64());
                match kind {
                    "text" => Some(Event::TextStart {
                        content_index: index,
                        partial: self.output.clone(),
                    }),
                    "thinking" => Some(Event::ThinkingStart {
                        content_index: index,
                        partial: self.output.clone(),
                    }),
                    _ => Some(Event::ToolcallStart {
                        content_index: index,
                        partial: self.output.clone(),
                    }),
                }
            }
            Some("content_block_delta") => {
                let index = self
                    .indices
                    .iter()
                    .position(|index| index.is_some() && *index == event["index"].as_u64())?;
                let delta = &event["delta"];
                match (delta["type"].as_str(), &mut self.output.content[index]) {
                    (Some("text_delta"), ContentBlock::Text(block)) => {
                        let text = delta["text"].as_str()?;
                        block.text.push_str(text);
                        Some(Event::TextDelta {
                            content_index: index,
                            delta: text.into(),
                            partial: self.output.clone(),
                        })
                    }
                    (Some("thinking_delta"), ContentBlock::Thinking(block)) => {
                        let text = delta["thinking"].as_str()?;
                        block.thinking.push_str(text);
                        Some(Event::ThinkingDelta {
                            content_index: index,
                            delta: text.into(),
                            partial: self.output.clone(),
                        })
                    }
                    (Some("signature_delta"), ContentBlock::Thinking(block)) => {
                        block
                            .thinking_signature
                            .get_or_insert_default()
                            .push_str(delta["signature"].as_str()?);
                        None
                    }
                    (Some("input_json_delta"), ContentBlock::ToolCall(block)) => {
                        let text = delta["partial_json"].as_str()?;
                        let partial = self.partial_json.entry(index).or_default();
                        partial.push_str(text);
                        block.arguments =
                            maho_ai::utils::json_parse::parse_streaming_json(Some(partial))
                                .as_object()
                                .cloned()
                                .unwrap_or_default();
                        Some(Event::ToolcallDelta {
                            content_index: index,
                            delta: text.into(),
                            partial: self.output.clone(),
                        })
                    }
                    _ => None,
                }
            }
            Some("content_block_stop") => {
                let index = self
                    .indices
                    .iter()
                    .position(|index| index.is_some() && *index == event["index"].as_u64())?;
                let event = match &mut self.output.content[index] {
                    ContentBlock::Text(block) => Some(Event::TextEnd {
                        content_index: index,
                        content: block.text.clone(),
                        partial: self.output.clone(),
                    }),
                    ContentBlock::Thinking(block) => Some(Event::ThinkingEnd {
                        content_index: index,
                        content: block.thinking.clone(),
                        partial: self.output.clone(),
                    }),
                    ContentBlock::ToolCall(block) => {
                        let partial = self.partial_json.remove(&index).unwrap_or_default();
                        block.arguments = crate::tools::map_tool_args(
                            &block.name,
                            maho_ai::utils::json_parse::parse_streaming_json(Some(&partial))
                                .as_object(),
                        );
                        Some(Event::ToolcallEnd {
                            content_index: index,
                            tool_call: block.clone(),
                            partial: self.output.clone(),
                        })
                    }
                    ContentBlock::Image(_) | ContentBlock::ProviderNative(_) => None,
                };
                self.indices[index] = None;
                event
            }
            _ => None,
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn context() -> StreamEventContext {
        StreamEventContext::new(
            maho_ai::models_generated::MODELS["anthropic"]
                .values()
                .next()
                .expect("model")
                .clone(),
            1,
            BTreeMap::new(),
        )
    }
    #[test]
    fn first_message_id_wins_across_lanes() {
        let mut context = context();
        assert!(
            context
                .apply_stream_event(&json!({"type":"message_start","message":{"id":"","usage":{}}}))
                .is_none()
        );
        assert_eq!(context.output.response_id, None);
        context.apply_stream_event(
            &json!({"type":"message_start","message":{"id":"msg_1","usage":{}}}),
        );
        context.note_response_id(Some("msg_2"));
        context.apply_stream_event(
            &json!({"type":"message_start","message":{"id":"msg_3","usage":{}}}),
        );
        assert_eq!(context.output.response_id.as_deref(), Some("msg_1"));
        let mut result_only = self::context();
        result_only.note_response_id(Some("msg_9"));
        assert_eq!(result_only.output.response_id.as_deref(), Some("msg_9"));
    }
    #[test]
    fn text_and_thinking_blocks_follow_sdk_indices_and_signatures() {
        let mut context = context();
        context.apply_stream_event(&json!({"type":"content_block_start","index":4,"content_block":{"type":"thinking"}})).expect("start");
        context.apply_stream_event(&json!({"type":"content_block_delta","index":4,"delta":{"type":"thinking_delta","thinking":"why"}})).expect("delta");
        assert!(context.apply_stream_event(&json!({"type":"content_block_delta","index":4,"delta":{"type":"signature_delta","signature":"sig"}})).is_none());
        context
            .apply_stream_event(&json!({"type":"content_block_stop","index":4}))
            .expect("stop");
        context.apply_stream_event(&json!({"type":"content_block_start","index":7,"content_block":{"type":"text","text":"ignored"}})).expect("start");
        context.apply_stream_event(&json!({"type":"content_block_delta","index":7,"delta":{"type":"text_delta","text":"hello"}})).expect("delta");
        let event = context
            .apply_stream_event(&json!({"type":"content_block_stop","index":7}))
            .expect("stop");
        assert!(matches!(event,Event::TextEnd {content_index:1,content,..} if content=="hello"));
        let ContentBlock::Thinking(block) = &context.output.content[0] else {
            panic!("thinking");
        };
        assert_eq!(block.thinking_signature.as_deref(), Some("sig"));
        assert!(context.apply_stream_event(&json!({"type":"content_block_delta","index":4,"delta":{"type":"thinking_delta","thinking":"late"}})).is_none());
    }
    #[test]
    fn tool_json_is_incremental_and_arguments_are_mapped_on_close() {
        let mut context = context();
        context.apply_stream_event(&json!({"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"call","name":"Read","input":{}}})).expect("start");
        for partial in ["{\"file_path\":\"", "src\"}"] {
            context.apply_stream_event(&json!({"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":partial}})).expect("delta");
        }
        let event = context
            .apply_stream_event(&json!({"type":"content_block_stop","index":0}))
            .expect("stop");
        let Event::ToolcallEnd { tool_call, .. } = event else {
            panic!("tool");
        };
        assert_eq!(tool_call.name, "read");
        assert_eq!(tool_call.arguments["path"], "src");
    }
    #[test]
    fn a_block_left_open_is_closed_before_the_next_block_starts() {
        let mut context = context();
        context.apply_stream_event(
            &json!({"type":"message_start","message":{"id":"msg_1","usage":{}}}),
        );
        context.apply_stream_event(
            &json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}),
        );
        context.apply_stream_event(&json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"deep"}}));
        // The SDK re-emits a block start without the open block's stop (a response restart).
        let event = context
            .apply_stream_event(
                &json!({"type":"content_block_start","index":0,"content_block":{"type":"text"}}),
            )
            .expect("start");
        assert!(matches!(
            event,
            Event::TextStart {
                content_index: 1,
                ..
            }
        ));
        assert_eq!(context.output.content.len(), 2);
        let ContentBlock::Thinking(block) = &context.output.content[0] else {
            panic!("thinking")
        };
        assert_eq!(block.thinking, "deep");
    }
    #[test]
    fn a_second_response_closes_open_blocks_and_records_a_restart_diagnostic() {
        let mut context = context();
        context.apply_stream_event(
            &json!({"type":"message_start","message":{"id":"msg_1","usage":{}}}),
        );
        context.apply_stream_event(
            &json!({"type":"content_block_start","index":0,"content_block":{"type":"thinking"}}),
        );
        context.apply_stream_event(&json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"reasoning"}}));
        context.apply_stream_event(
            &json!({"type":"message_start","message":{"id":"msg_2","usage":{}}}),
        );
        assert_eq!(
            context.output.response_id.as_deref(),
            Some("msg_1"),
            "the first response id wins"
        );
        let diagnostic = context
            .output
            .diagnostics
            .as_ref()
            .expect("diagnostics")
            .last()
            .expect("restart diagnostic");
        assert_eq!(diagnostic.kind, RESPONSE_RESTART_DIAGNOSTIC);
        assert_eq!(
            diagnostic.details.as_ref().expect("details")["closedBlocks"],
            1
        );
        assert_eq!(diagnostic.details.as_ref().expect("details")["response"], 2);
        let event = context
            .apply_stream_event(
                &json!({"type":"content_block_start","index":0,"content_block":{"type":"text"}}),
            )
            .expect("text start");
        assert!(
            matches!(
                event,
                Event::TextStart {
                    content_index: 1,
                    ..
                }
            ),
            "the later response's blocks append after the earlier ones"
        );
    }
    #[test]
    fn begin_attempt_resets_response_id_and_usage() {
        let mut context = context();
        context.apply_stream_event(&json!({"type":"message_start","message":{"id":"msg_attempt_1","usage":{"input_tokens":12,"output_tokens":3}}}));
        assert_eq!(context.output.response_id.as_deref(), Some("msg_attempt_1"));
        assert_eq!(context.output.usage.input, 12);
        context.begin_attempt();
        assert_eq!(context.output.response_id, None);
        assert_eq!(context.output.usage.input, 0);
        context.note_response_id(Some("msg_attempt_2"));
        assert_eq!(context.output.response_id.as_deref(), Some("msg_attempt_2"));
    }
}
