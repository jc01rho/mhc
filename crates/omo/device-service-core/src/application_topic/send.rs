use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

use super::inbox::is_application_topic;
use crate::local_api::proof::mint_id;
use crate::local_api::protocol::ClientInfo;
use crate::local_api::{ConnectOptions, LocalApiError, connect_local_api};

pub struct SendApplicationTopicMessage<'a> {
    pub device: &'a str,
    pub topic: &'a str,
    pub body: Value,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendApplicationTopicResult {
    Accepted { seq: i64, inbox_path: String },
    Refused { code: String, reason: String },
    Uncertain { reason: String },
}

fn safe_integer(value: &Value) -> Option<i64> {
    const MAX: i64 = 9_007_199_254_740_991;
    let integer = value.as_i64().or_else(|| {
        let number = value.as_f64()?;
        if !(-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&number)
            || number.fract() != 0.0
        {
            return None;
        }
        format!("{number:.0}").parse().ok()
    })?;
    (-MAX..=MAX).contains(&integer).then_some(integer)
}

fn result_of(response: &Value) -> SendApplicationTopicResult {
    let state = response.get("state").and_then(Value::as_str);
    if state == Some("applied") {
        let answer = response.get("response");
        if let Some(answer) = answer.and_then(Value::as_object)
            && answer.get("accepted").and_then(Value::as_bool) == Some(true)
            && let (Some(seq), Some(path)) = (
                answer.get("seq").and_then(safe_integer),
                answer.get("inboxPath").and_then(Value::as_str),
            )
        {
            return SendApplicationTopicResult::Accepted {
                seq,
                inbox_path: path.to_owned(),
            };
        }
        return SendApplicationTopicResult::Uncertain {
            reason: "the target answered mesh.message with a result this client cannot read".into(),
        };
    }
    let error = response.get("error");
    let code = error
        .and_then(|error| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    let reason = error
        .and_then(|error| error.get("message"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("the op ended {}", state.unwrap_or("undefined")));
    if state == Some("refused")
        && error
            .and_then(|error| error.get("uncertain"))
            .and_then(Value::as_bool)
            != Some(true)
    {
        SendApplicationTopicResult::Refused {
            code: code.to_owned(),
            reason,
        }
    } else {
        SendApplicationTopicResult::Uncertain {
            reason: format!("{code}: {reason}"),
        }
    }
}

pub async fn send_application_topic_message(
    message: SendApplicationTopicMessage<'_>,
    state_dir: Option<&Path>,
    version: &str,
) -> Result<SendApplicationTopicResult, LocalApiError> {
    if !is_application_topic(message.topic) {
        return Ok(SendApplicationTopicResult::Refused {
            code: "invalid_topic".into(),
            reason: format!(
                "the device service refuses the topic name {:?}",
                message.topic
            ),
        });
    }
    let op_id = mint_id()?;
    let default_state_dir;
    let state_dir = match state_dir {
        Some(state_dir) => state_dir,
        None => {
            default_state_dir = crate::state_dir::device_service_state_dir();
            &default_state_dir
        }
    };
    let client =
        match connect_local_api(ConnectOptions::new(state_dir, ClientInfo::cli(version))).await {
            Ok(client) => client,
            Err(error) => {
                return Ok(SendApplicationTopicResult::Refused {
                    code: error.code,
                    reason: error.reason,
                });
            }
        };
    let mut events = client.subscribe();
    let operation = async {
        let requested = client
            .request(
                "machine.batch",
                json!({
                    "device": message.device,
                    "ops": [{
                        "op_id": op_id,
                        "op": "mesh.message",
                        "args": { "topic": message.topic, "body": message.body }
                    }]
                }),
            )
            .await;
        if let Err(error) = requested {
            return if error.is("request_timeout") {
                SendApplicationTopicResult::Uncertain {
                    reason: error.reason,
                }
            } else {
                SendApplicationTopicResult::Refused {
                    code: error.code,
                    reason: error.reason,
                }
            };
        }
        while let Some(event) = events.recv().await {
            if event.get("kind").and_then(Value::as_str) != Some("machine.op_result")
                || event.get("op_id").and_then(Value::as_str) != Some(op_id.as_str())
            {
                continue;
            }
            return event.get("response").map_or_else(
                || SendApplicationTopicResult::Uncertain {
                    reason: "the result arrived as a blob".into(),
                },
                result_of,
            );
        }
        SendApplicationTopicResult::Uncertain {
            reason: "the connection closed before the result".into(),
        }
    };
    let result = match tokio::time::timeout(Duration::from_secs(120), operation).await {
        Ok(result) => result,
        Err(_) => SendApplicationTopicResult::Uncertain {
            reason: "no result within 120000 ms".into(),
        },
    };
    client.close().await;
    Ok(result)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{SendApplicationTopicResult, result_of};

    #[test]
    fn applied_result_requires_a_safe_sequence_and_inbox_path() {
        for answer in [
            json!({ "accepted": true, "seq": "7", "inboxPath": "/inbox" }),
            json!({ "accepted": true, "seq": 9_007_199_254_740_992_u64, "inboxPath": "/inbox" }),
            json!({ "accepted": true, "seq": 1.5, "inboxPath": "/inbox" }),
            json!({ "accepted": true, "seq": 7 }),
        ] {
            assert!(matches!(
                result_of(&json!({ "state": "applied", "response": answer })),
                SendApplicationTopicResult::Uncertain { .. }
            ));
        }
        assert!(matches!(
            result_of(&json!({
                "state": "applied",
                "response": { "accepted": true, "seq": -1, "inboxPath": "/inbox" }
            })),
            SendApplicationTopicResult::Accepted { seq: -1, .. }
        ));
    }

    #[test]
    fn a_refusal_with_an_uncertain_result_is_not_a_definite_refusal() {
        assert!(matches!(
            result_of(&json!({
                "state": "refused",
                "error": { "code": "timeout", "message": "late", "uncertain": true }
            })),
            SendApplicationTopicResult::Uncertain { .. }
        ));
    }
}
