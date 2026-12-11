//! Port of senpi `packages/coding-agent/src/core/user-language.ts`.
//!
//! The user's reply language, carried through long English stretches of context (omo#11527).
//! A long session puts a lot of English between the user's last message and the next reply:
//! tool results, skill bodies, harness notices, and after a compaction an English summary in
//! place of the user's own turns. Each request therefore carries a short note naming the
//! language of the user's own messages after such a stretch. The note is derived only from
//! the messages themselves, at fixed positions, so every request extends the previous one
//! unchanged and the provider's cache prefix stays valid.

use std::collections::HashMap;

use serde_json::Value;

use crate::tool_result_user_words::{follower_message, tool_result_user_words};

/// Harness text (tool output, notices, summaries) since the user's last message that earns a note.
pub const REPLY_LANGUAGE_NOTE_MIN_CHARS: usize = 4000;

pub fn reply_language_note(language: &str) -> String {
    format!(
        "Reply language: the language of the user's messages ({language}). The text since the user's last message is tool output, files, notices or a summary; keep writing to the user in {language}."
    )
}

fn noted_language(text: &str) -> Option<String> {
    let start = text.find("Reply language: the language of the user's messages (")?;
    let rest = &text[start + "Reply language: the language of the user's messages (".len()..];
    let captured: String = rest
        .chars()
        .take_while(|ch| *ch != ')' && *ch != '\n')
        .collect();
    if captured.is_empty() || !rest.starts_with(&format!("{captured})")) {
        return None;
    }
    Some(captured)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ScriptName {
    Hangul,
    Kana,
    Han,
    Thai,
    Greek,
    Hebrew,
    Cyrillic,
    Arabic,
    Devanagari,
}

fn script_of(ch: char) -> Option<ScriptName> {
    let cp = ch as u32;
    if (0x1100..=0x11FF).contains(&cp)
        || (0x302E..=0x302F).contains(&cp)
        || (0x3130..=0x318F).contains(&cp)
        || (0xA960..=0xA97F).contains(&cp)
        || (0xAC00..=0xD7A3).contains(&cp)
        || (0xD7B0..=0xD7FF).contains(&cp)
        || (0xFFA0..=0xFFDC).contains(&cp)
    {
        return Some(ScriptName::Hangul);
    }
    if (0x3040..=0x309F).contains(&cp)
        || (0x30A0..=0x30FF).contains(&cp)
        || (0x31F0..=0x31FF).contains(&cp)
        || (0xFF66..=0xFF9D).contains(&cp)
    {
        return Some(ScriptName::Kana);
    }
    if (0x3400..=0x4DBF).contains(&cp)
        || (0x4E00..=0x9FFF).contains(&cp)
        || (0xF900..=0xFAFF).contains(&cp)
        || (0x20000..=0x2A6DF).contains(&cp)
        || (0x2A700..=0x2B73F).contains(&cp)
        || (0x2B740..=0x2B81F).contains(&cp)
        || (0x2B820..=0x2CEAF).contains(&cp)
        || (0x2CEB0..=0x2EBEF).contains(&cp)
        || (0x30000..=0x3134F).contains(&cp)
    {
        return Some(ScriptName::Han);
    }
    if (0x0E00..=0x0E7F).contains(&cp) {
        return Some(ScriptName::Thai);
    }
    if (0x0370..=0x03FF).contains(&cp) || (0x1F00..=0x1FFF).contains(&cp) {
        return Some(ScriptName::Greek);
    }
    if (0x0590..=0x05FF).contains(&cp) || (0xFB1D..=0xFB4F).contains(&cp) {
        return Some(ScriptName::Hebrew);
    }
    if (0x0400..=0x04FF).contains(&cp)
        || (0x0500..=0x052F).contains(&cp)
        || (0x2DE0..=0x2DFF).contains(&cp)
        || (0xA640..=0xA69F).contains(&cp)
        || (0x1C80..=0x1C8F).contains(&cp)
    {
        return Some(ScriptName::Cyrillic);
    }
    if (0x0600..=0x06FF).contains(&cp)
        || (0x0750..=0x077F).contains(&cp)
        || (0x08A0..=0x08FF).contains(&cp)
        || (0xFB50..=0xFDFF).contains(&cp)
        || (0xFE70..=0xFEFF).contains(&cp)
    {
        return Some(ScriptName::Arabic);
    }
    if (0x0900..=0x097F).contains(&cp) || (0xA8E0..=0xA8FF).contains(&cp) {
        return Some(ScriptName::Devanagari);
    }
    None
}

fn is_latin(ch: char) -> bool {
    if !ch.is_ascii_alphabetic() && !(0x00C0..=0x024F).contains(&(ch as u32)) {
        return false;
    }
    ch.is_alphabetic()
}

fn is_spaced(script: ScriptName) -> bool {
    matches!(
        script,
        ScriptName::Hangul
            | ScriptName::Greek
            | ScriptName::Hebrew
            | ScriptName::Cyrillic
            | ScriptName::Arabic
            | ScriptName::Devanagari
    )
}

const SCRIPT_SHARE: f64 = 0.3;
const UNSPACED_CHARS_PER_WORD: f64 = 2.0;

/// What one user message says about the reply language.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyLanguageReading {
    None,
    Latin,
    Language(String),
}

/// Fenced or inline code, links and tagged blocks are not the user's prose.
fn user_prose(text: &str) -> String {
    let mut out = text.to_owned();
    loop {
        let Some(start) = out.find("```") else { break };
        let Some(end) = out[start + 3..].find("```") else {
            break;
        };
        let end = start + 3 + end + 3;
        out.replace_range(start..end, " ");
    }
    let mut cleaned = String::with_capacity(out.len());
    let mut chars = out.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '`' {
            let mut closed = false;
            for inner in chars.by_ref() {
                if inner == '`' {
                    closed = true;
                    break;
                }
                if inner == '\n' {
                    cleaned.push('\n');
                    break;
                }
            }
            if closed {
                cleaned.push(' ');
            }
            continue;
        }
        if ch == '<' {
            let rest: String = chars.clone().take(64).collect();
            if let Some(close) = rest.find('>') {
                let tag_inner = &rest[..close];
                let name_end = tag_inner
                    .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
                    .unwrap_or(tag_inner.len());
                let name = &tag_inner[..name_end];
                let valid_name = !name.is_empty()
                    && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
                if valid_name {
                    let closing = format!("</{name}>");
                    let after_tag = close + 1;
                    let tail: String = chars.clone().skip(after_tag).take(4096).collect();
                    if let Some(end_rel) = tail.find(&closing) {
                        for _ in 0..(after_tag + end_rel + closing.len()) {
                            chars.next();
                        }
                        cleaned.push(' ');
                        continue;
                    }
                }
            }
        }
        cleaned.push(ch);
    }
    let mut result = String::with_capacity(cleaned.len());
    let mut rest = cleaned.as_str();
    loop {
        let lower_start = rest
            .char_indices()
            .find(|(_, ch)| *ch == 'h')
            .map(|(index, _)| index);
        let Some(start) = lower_start.filter(|index| {
            rest[*index..].starts_with("http://") || rest[*index..].starts_with("https://")
        }) else {
            result.push_str(rest);
            break;
        };
        result.push_str(&rest[..start]);
        let url_len = rest[start..]
            .chars()
            .take_while(|ch| !ch.is_whitespace())
            .map(char::len_utf8)
            .sum::<usize>();
        result.push(' ');
        rest = &rest[start + url_len..];
    }
    result
}

pub fn read_reply_language(text: &str) -> ReplyLanguageReading {
    let prose = user_prose(text);
    let mut weights: HashMap<ScriptName, f64> = HashMap::new();
    let mut latin_words: f64 = 0.0;
    for word in prose.split_whitespace() {
        let mut scripted = false;
        let mut counts: HashMap<ScriptName, usize> = HashMap::new();
        for ch in word.chars() {
            if let Some(script) = script_of(ch) {
                *counts.entry(script).or_default() += 1;
            }
        }
        for (script, count) in counts {
            let weight = if is_spaced(script) {
                1.0
            } else {
                count as f64 / UNSPACED_CHARS_PER_WORD
            };
            *weights.entry(script).or_insert(0.0) += weight;
            scripted = true;
        }
        if !scripted && word.chars().any(is_latin) {
            latin_words += 1.0;
        }
    }
    let kana = weights.get(&ScriptName::Kana).copied().unwrap_or(0.0);
    let han = weights.get(&ScriptName::Han).copied().unwrap_or(0.0);
    if kana > 0.0 {
        weights.insert(ScriptName::Kana, kana + han);
        weights.remove(&ScriptName::Han);
    }
    let mut best: Option<(ScriptName, f64)> = None;
    let mut total = latin_words;
    for (name, weight) in &weights {
        total += *weight;
        if best.is_none_or(|(_, best_weight)| *weight > best_weight) {
            best = Some((*name, *weight));
        }
    }
    if total == 0.0 {
        return ReplyLanguageReading::None;
    }
    let Some((best_name, best_weight)) = best else {
        return ReplyLanguageReading::Latin;
    };
    if best_weight < total * SCRIPT_SHARE {
        return ReplyLanguageReading::Latin;
    }
    let language = match best_name {
        ScriptName::Han => "Chinese".to_owned(),
        ScriptName::Hangul => "Korean".to_owned(),
        ScriptName::Kana => "Japanese".to_owned(),
        ScriptName::Thai => "Thai".to_owned(),
        ScriptName::Greek => "Greek".to_owned(),
        ScriptName::Hebrew => "Hebrew".to_owned(),
        ScriptName::Cyrillic => "Cyrillic script".to_owned(),
        ScriptName::Arabic => "Arabic script".to_owned(),
        ScriptName::Devanagari => "Devanagari script".to_owned(),
    };
    ReplyLanguageReading::Language(language)
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .map(|block| {
                block
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn read_user_message(content: &Value) -> ReplyLanguageReading {
    let text = text_of(content);
    match noted_language(&text) {
        Some(language) => ReplyLanguageReading::Language(language),
        None => read_reply_language(&text),
    }
}

/// Reads the user's own messages, newest first, until one has words.
pub fn latest_reply_language(messages: &[Value]) -> Option<String> {
    for message in messages.iter().rev() {
        if message.get("role").and_then(Value::as_str) != Some("user") {
            continue;
        }
        let Some(content) = message.get("content") else {
            continue;
        };
        match read_user_message(content) {
            ReplyLanguageReading::None => continue,
            ReplyLanguageReading::Language(language) => return Some(language),
            ReplyLanguageReading::Latin => return None,
        }
    }
    None
}

fn harness_text_length(message: &Value) -> usize {
    match message.get("role").and_then(Value::as_str) {
        Some("toolResult") | Some("custom") => message
            .get("content")
            .map_or(0, |content| text_of(content).chars().count()),
        Some("bashExecution") => {
            if message.get("excludeFromContext").and_then(Value::as_bool) == Some(true) {
                0
            } else {
                let command = message.get("command").map_or("", |value| {
                    if let Value::String(text) = value {
                        text.as_str()
                    } else {
                        ""
                    }
                });
                let output = message.get("output").map_or("", |value| {
                    if let Value::String(text) = value {
                        text.as_str()
                    } else {
                        ""
                    }
                });
                command.chars().count() + output.chars().count()
            }
        }
        Some("branchSummary") => message
            .get("summary")
            .and_then(Value::as_str)
            .map_or(0, |text| text.chars().count()),
        _ => 0,
    }
}

/// Inserts a reply-language note after a tool-result run that the next assistant message (or
/// the end) follows, once harness text since the user's last message reaches the threshold and
/// the user writes a non-Latin language.
pub fn insert_reply_language_notes(messages: Vec<Value>) -> Vec<Value> {
    let mut language: Option<String> = None;
    let mut pending = 0usize;
    let mut result: Option<Vec<Value>> = None;
    for index in 0..messages.len() {
        let message = &messages[index];
        if let Some(out) = result.as_mut() {
            out.push(message.clone());
        }
        let role = message
            .get("role")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if role == "user" {
            if let Some(content) = message.get("content") {
                match read_user_message(content) {
                    ReplyLanguageReading::None => {}
                    ReplyLanguageReading::Latin => language = None,
                    ReplyLanguageReading::Language(next) => language = Some(next),
                }
            }
            pending = 0;
            continue;
        }
        if role == "compactionSummary" {
            language = message
                .get("userLanguage")
                .and_then(Value::as_str)
                .map(str::to_owned);
            pending = 0;
            continue;
        }
        if role == "toolResult" && !tool_result_user_words(message).is_empty() {
            pending = 0;
            continue;
        }
        let length = harness_text_length(message);
        if length == 0 {
            continue;
        }
        pending += length;
        let next_role = messages
            .get(index + 1)
            .and_then(|next| next.get("role").and_then(Value::as_str));
        if role != "toolResult" || language.is_none() || pending < REPLY_LANGUAGE_NOTE_MIN_CHARS {
            continue;
        }
        if next_role.is_some() && next_role != Some("assistant") {
            continue;
        }
        let note = reply_language_note(language.as_deref().unwrap_or_default());
        let out = result.get_or_insert_with(|| messages[..=index].to_vec());
        out.push(follower_message(
            vec![serde_json::json!({"type": "text", "text": note})],
            message,
        ));
        pending = 0;
    }
    result.unwrap_or(messages)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_the_upstream_language_cases() {
        assert_eq!(
            read_reply_language("아직이야? 얼마나 진행됐어"),
            ReplyLanguageReading::Language("Korean".to_owned())
        );
        assert_eq!(
            read_reply_language("PR #123 리뷰해줘 bundle-inputs check도 돌려"),
            ReplyLanguageReading::Language("Korean".to_owned())
        );
        assert_eq!(
            read_reply_language(
                "<environment_context>\n  <cwd>/repo</cwd>\n</environment_context>\n고쳐줘"
            ),
            ReplyLanguageReading::Language("Korean".to_owned())
        );
        assert_eq!(
            read_reply_language("このテストを直してください"),
            ReplyLanguageReading::Language("Japanese".to_owned())
        );
        assert_eq!(
            read_reply_language("帮我看一下这个测试为什么失败"),
            ReplyLanguageReading::Language("Chinese".to_owned())
        );
        assert_eq!(
            read_reply_language("Почини этот тест, пожалуйста"),
            ReplyLanguageReading::Language("Cyrillic script".to_owned())
        );
        assert_eq!(
            read_reply_language("please translate 안녕 into English for the greeting screen"),
            ReplyLanguageReading::Latin
        );
        assert_eq!(
            read_reply_language("corrige ce test s'il te plaît"),
            ReplyLanguageReading::Latin
        );
        assert_eq!(
            read_reply_language("```\n빌드 실패\n```"),
            ReplyLanguageReading::None
        );
    }

    #[test]
    fn inserts_one_note_after_long_tool_output_and_keeps_prefix_stable() {
        let long = "The build finished and every check reported green on this head. "
            .repeat(REPLY_LANGUAGE_NOTE_MIN_CHARS.div_ceil(60) + 1);
        let user = json!({"role": "user", "content": "아직이야? 얼마나 진행됐어", "timestamp": 1});
        let call = json!({"role": "assistant", "content": [{"type": "toolCall", "id": "call-1", "name": "read", "arguments": {}}], "stopReason": "toolUse", "timestamp": 2});
        let result = json!({"role": "toolResult", "toolCallId": "call-1", "toolName": "read", "content": [{"type": "text", "text": long}], "isError": false, "timestamp": 3});
        let first = insert_reply_language_notes(vec![user.clone(), call.clone(), result.clone()]);
        assert_eq!(first.len(), 4);
        assert_eq!(first[3]["role"], "user");
        assert_eq!(
            first[3]["content"][0]["text"],
            reply_language_note("Korean")
        );
        let second = insert_reply_language_notes(vec![
            user,
            call,
            result,
            json!({"role": "assistant", "content": [{"type": "toolCall", "id": "call-2", "name": "read", "arguments": {}}], "stopReason": "toolUse", "timestamp": 4}),
            json!({"role": "toolResult", "toolCallId": "call-2", "toolName": "read", "content": [{"type": "text", "text": "ok"}], "isError": false, "timestamp": 5}),
        ]);
        assert_eq!(second[..first.len()], first[..]);
    }

    #[test]
    fn adds_no_note_for_an_english_user_or_a_short_result() {
        let long = "The build finished and every check reported green on this head. "
            .repeat(REPLY_LANGUAGE_NOTE_MIN_CHARS.div_ceil(60) + 1);
        for (user_text, output) in [
            (
                "check the build log and fix the failing test",
                long.as_str(),
            ),
            ("빌드 로그 확인해줘", "ok"),
        ] {
            let messages = vec![
                json!({"role": "user", "content": user_text, "timestamp": 1}),
                json!({"role": "assistant", "content": [], "timestamp": 2}),
                json!({"role": "toolResult", "toolCallId": "call-1", "toolName": "read", "content": [{"type": "text", "text": output}], "isError": false, "timestamp": 3}),
            ];
            let out = insert_reply_language_notes(messages.clone());
            assert_eq!(out, messages);
        }
    }

    #[test]
    fn converting_twice_keeps_one_note() {
        let long = "The build finished and every check reported green on this head. "
            .repeat(REPLY_LANGUAGE_NOTE_MIN_CHARS.div_ceil(60) + 1);
        let messages = vec![
            json!({"role": "user", "content": "고쳐줘", "timestamp": 1}),
            json!({"role": "assistant", "content": [], "timestamp": 2}),
            json!({"role": "toolResult", "toolCallId": "call-1", "toolName": "read", "content": [{"type": "text", "text": long}], "isError": false, "timestamp": 3}),
        ];
        let once = insert_reply_language_notes(messages);
        let twice = insert_reply_language_notes(once.clone());
        let notes = twice
            .iter()
            .filter(|message| {
                message["content"].as_array().is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block["text"]
                            .as_str()
                            .is_some_and(|text| text.contains("Reply language:"))
                    })
                })
            })
            .count();
        assert_eq!(notes, 1);
        assert_eq!(twice, once);
    }
}
