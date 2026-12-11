//! `thread_retract`: withdraw a queued follow-up by its promised turn id (FAP, #15871).
//!
//! Upstream counterpart: `thread/control/retract.ts`. The retract and the receiver's drain take a queued row by the
//! same claim (`refuse_queued` refuses only a row still queued), so exactly one of them gets it: a turn that started
//! first answers `too_late` with its status. Only the follow-up's own sender may withdraw it.

use serde::Serialize;
use serde_json::{Value, json};

use crate::thread::contracts_results::ThreadRetractOk;
use crate::thread::errors::thread_tool_failure;
use crate::thread::store_api::GatewayStoreApi;
use crate::thread::types::{DeliveryRow, DeliveryState, RefusalReason};

use super::operations::error_json;

fn status_of(row: &DeliveryRow) -> &'static str {
    match row.state {
        DeliveryState::Queued => "queued",
        DeliveryState::Admitting | DeliveryState::Admitted | DeliveryState::Uncertain => "running",
        DeliveryState::Applied => "completed",
        DeliveryState::Refused => "canceled",
    }
}

fn answer(thread: &str, turn_id: &str, retracted: bool, latest: &DeliveryRow) -> Value {
    let mut value = serde_json::to_value(ThreadRetractOk {
        thread: thread.to_owned(),
        turn_id: turn_id.to_owned(),
        retracted,
        reason: if retracted { "retracted" } else { "too_late" }.to_owned(),
        status: status_of(latest).to_owned(),
    })
    .unwrap_or(Value::Null);
    if let Some(object) = value.as_object_mut() {
        object.insert("kind".into(), json!("ok"));
    }
    value
}

/// Withdraws a follow-up that has not started its turn. `sender` is the caller's sender principal, as its own
/// sends recorded it (`session:<durable id>`).
pub fn retract_queued_turn(
    store: &dyn GatewayStoreApi,
    thread: &str,
    turn_id: &str,
    sender: &str,
) -> Result<Value, crate::thread::store_ops::StoreError> {
    let rows = store.list(Some(thread), None)?;
    let row = rows.iter().find(|candidate| {
        candidate
            .reserved_turn_epoch
            .is_some_and(|epoch| epoch.to_string() == turn_id)
    });
    // FAP: a steer joined the running turn, so there is no queued turn to withdraw; interrupting it is the remedy.
    if row.is_none()
        && rows.iter().any(|candidate| {
            candidate.admission_kind.as_deref() == Some("steered")
                && candidate
                    .turn_epoch
                    .is_some_and(|epoch| epoch.to_string() == turn_id)
        })
    {
        return Ok(error_json(thread_tool_failure(
            "invalid_arguments",
            format!("Turn {turn_id} of thread {thread} is a steer, not a queued turn."),
            "A steer goes into the running turn: interrupt that turn instead (tool.thread_interrupt({ thread, turn_id }) in an eval cell).",
            Some(
                json!({ "thread": thread, "turn_id": turn_id, "reason": "steer_not_retractable" }),
            ),
        )));
    }
    let Some(row) = row else {
        return Ok(error_json(thread_tool_failure(
            "not_found",
            format!("Thread {thread} holds no follow-up promised turn {turn_id}."),
            "Read the thread (tool.thread_read() in an eval cell): queued_turns lists the turns that can still be withdrawn.",
            Some(json!({ "thread": thread, "turn_id": turn_id })),
        )));
    };
    if row.sender != sender {
        return Ok(error_json(thread_tool_failure(
            "scope_denied",
            format!(
                "Turn {turn_id} of thread {thread} was queued by another sender; only its sender can withdraw it."
            ),
            "Ask the session that sent it to withdraw it, or interrupt the turn once it starts.",
            Some(json!({ "thread": thread, "turn_id": turn_id, "reason": "not_sender" })),
        )));
    }
    if store.refuse_queued(store.now(), &row.delivery_id, RefusalReason::Retracted)? {
        let mut refused = row.clone();
        refused.state = DeliveryState::Refused;
        return Ok(answer(thread, turn_id, true, &refused));
    }
    let latest = store
        .delivery_view(&row.delivery_id)?
        .map(|view| view.row)
        .unwrap_or_else(|| row.clone());
    let retracted =
        latest.state == DeliveryState::Refused && latest.reason.as_deref() == Some("retracted");
    Ok(answer(thread, turn_id, retracted, &latest))
}
