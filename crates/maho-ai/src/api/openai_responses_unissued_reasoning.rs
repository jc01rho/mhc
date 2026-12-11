//! Port of senpi packages/ai/src/api/openai-responses-unissued-reasoning.ts.
//!
//! A replayed reasoning item's `encrypted_content` is bound to the caller that issued it. Once a
//! request is served as another caller every later request fails until those items stop replaying;
//! dropping only `encrypted_content` still fails while the item `id` remains, so the whole item goes.

use serde_json::{Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};

use crate::session_resources::register_session_resource_cleanup;
use crate::utils::tool_choice_fallback::HttpFailure;

static UNISSUED_REASONING_ITEMS: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

static CLEANUP_REGISTERED: LazyLock<()> = LazyLock::new(|| {
    let _ = register_session_resource_cleanup(Arc::new(|session_id: Option<&str>| {
        let mut items = UNISSUED_REASONING_ITEMS
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        match session_id {
            None => items.clear(),
            Some(id) => {
                let prefix = format!("{id}\u{0}");
                items.retain(|key| !key.starts_with(prefix.as_str()));
            }
        }
        Ok(())
    }));
});

pub fn is_unissued_reasoning_error(error: &HttpFailure) -> bool {
    if !error
        .message
        .to_lowercase()
        .contains("encrypted_content was not issued to this caller")
    {
        return false;
    }
    error.status.is_none() || error.status == Some(400)
}

fn reasoning_item_id(item: &Value) -> Option<&str> {
    if item.get("type").and_then(Value::as_str) != Some("reasoning") {
        return None;
    }
    item.get("id").and_then(Value::as_str)
}

pub struct UnissuedReasoningReplay {
    dropped: HashSet<String>,
    prefix: Option<String>,
}

impl UnissuedReasoningReplay {
    pub fn new(base_url: &str, model_id: &str, session_id: Option<&str>) -> Self {
        let _ = &*CLEANUP_REGISTERED;
        let prefix = session_id.map(|id| format!("{id}\u{0}{base_url}\u{0}{model_id}\u{0}"));
        let dropped = match prefix.as_deref() {
            Some(prefix) => UNISSUED_REASONING_ITEMS
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .iter()
                .filter_map(|key| key.strip_prefix(prefix))
                .map(str::to_owned)
                .collect(),
            None => HashSet::new(),
        };
        Self { dropped, prefix }
    }

    pub fn strip(&self, params: &Map<String, Value>) -> Map<String, Value> {
        if self.dropped.is_empty() {
            return params.clone();
        }
        let Some(input) = params.get("input").and_then(Value::as_array) else {
            return params.clone();
        };
        let kept: Vec<Value> = input
            .iter()
            .filter(|item| reasoning_item_id(item).is_none_or(|id| !self.dropped.contains(id)))
            .cloned()
            .collect();
        if kept.len() == input.len() {
            return params.clone();
        }
        let mut next = params.clone();
        next.insert("input".into(), Value::Array(kept));
        next
    }

    pub fn learn_from(&mut self, error: &HttpFailure, params: &Map<String, Value>) -> bool {
        if !is_unissued_reasoning_error(error) {
            return false;
        }
        let Some(input) = params.get("input").and_then(Value::as_array) else {
            return false;
        };
        let mut learned = false;
        let mut additions: Vec<String> = Vec::new();
        for item in input {
            let Some(id) = reasoning_item_id(item) else {
                continue;
            };
            if self.dropped.contains(id) {
                continue;
            }
            self.dropped.insert(id.to_owned());
            if let Some(prefix) = self.prefix.as_deref() {
                let mut full = String::with_capacity(prefix.len() + id.len());
                full.push_str(prefix);
                full.push_str(id);
                additions.push(full);
            }
            learned = true;
        }
        if !additions.is_empty() {
            UNISSUED_REASONING_ITEMS
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .extend(additions);
        }
        learned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn params(input: Value) -> Map<String, Value> {
        json!({"input": input}).as_object().expect("params").clone()
    }

    fn reasoning_ids(input: &Value) -> Vec<String> {
        input
            .as_array()
            .expect("input")
            .iter()
            .filter(|item| item.get("type").and_then(Value::as_str) == Some("reasoning"))
            .map(|item| {
                item.get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect()
    }

    #[test]
    fn drops_rejected_reasoning_and_keeps_later_issued_reasoning() {
        let replay = UnissuedReasoningReplay::new("https://example.invalid", "model", None);
        let sent = params(json!([
            {"type": "reasoning", "id": "rs_old"},
            {"type": "message", "role": "user"},
        ]));
        let mut learning = UnissuedReasoningReplay::new("https://example.invalid", "model", None);
        let failure = HttpFailure {
            status: Some(400),
            message: "reasoning encrypted_content was not issued to this caller".into(),
        };
        assert!(learning.learn_from(&failure, &sent));
        let stripped = learning.strip(&sent);
        assert_eq!(reasoning_ids(&stripped["input"]), Vec::<String>::new());
        let _ = replay;
    }

    #[test]
    fn session_scoped_learning_persists_then_cleanup_drops_it() {
        let session = format!("unissued-session-{}", std::process::id());
        let failure = HttpFailure {
            status: Some(400),
            message: "reasoning encrypted_content was not issued to this caller".into(),
        };
        let sent = params(json!([
            {"type": "reasoning", "id": "rs_old"},
            {"type": "reasoning", "id": "rs_new"},
            {"type": "message", "role": "user"},
        ]));
        let mut first =
            UnissuedReasoningReplay::new("https://example.invalid", "model", Some(&session));
        assert!(first.learn_from(
            &failure,
            &params(json!([
                {"type": "reasoning", "id": "rs_old"},
            ]))
        ));
        let later =
            UnissuedReasoningReplay::new("https://example.invalid", "model", Some(&session));
        assert_eq!(reasoning_ids(&later.strip(&sent)["input"]), vec!["rs_new"]);
        crate::session_resources::cleanup_session_resources(Some(&session)).expect("cleanup");
        let after_cleanup =
            UnissuedReasoningReplay::new("https://example.invalid", "model", Some(&session));
        assert_eq!(
            reasoning_ids(&after_cleanup.strip(&sent)["input"]),
            vec!["rs_old", "rs_new"]
        );
    }

    #[test]
    fn leaves_an_unrelated_400_alone() {
        let mut replay = UnissuedReasoningReplay::new("https://example.invalid", "model", None);
        let sent = params(json!([{"type": "reasoning", "id": "rs_old"}]));
        let failure = HttpFailure {
            status: Some(400),
            message: "Invalid value for 'input'.".into(),
        };
        assert!(!replay.learn_from(&failure, &sent));
        assert_eq!(replay.strip(&sent), sent);
    }
}
