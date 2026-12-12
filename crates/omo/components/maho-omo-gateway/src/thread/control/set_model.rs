//! `thread_set_model`'s one body and its outcome classifier (#14939).
//!
//! Upstream counterpart: `thread/control/set-model.ts`. A `set_model` reply acknowledges a switch the holder keeps
//! until its next compaction exactly as one it applied, so only the holder's state read after the reply tells them
//! apart. The level goes onto the selected model only once that model is in effect (never onto the old one); a
//! refused or failed level rolls the switch back. The outcome is then classified from the state read after all of
//! that settled, never from what was attempted.

use serde_json::{Value, json};

use crate::thread::contracts_results::{
    ThreadModelInEffect, ThreadPendingModelSwitch, ThreadSetModelOk,
};
use crate::thread::contracts_state::ThreadModel;
use crate::thread::errors::thread_tool_failure;

use super::operations::{
    apply_thinking_level_value, error_json, ok_json, restore_model_state_value, same_model,
};
use super::port::{
    ControlError, ControlResult, SessionControl, SessionModelState, control_identity, refuse,
};
use crate::thread::model_match::{
    ModelChoice, exact_model, match_model_with_thinking, model_pattern_failure,
};

fn in_effect(state: &SessionModelState) -> ThreadModelInEffect {
    ThreadModelInEffect {
        model: state.model.clone(),
        thinking_level: state.thinking_level.clone(),
    }
}

fn failure_detail(error: &ControlError) -> String {
    match error {
        ControlError::Refused(failure) => failure.code.to_string(),
        ControlError::Transport(message) => message.clone(),
    }
}

/// The holder's state before a switch with a suffix, which a refused level rolls back to and the outcome compares
/// with. A plain switch reads none. A read that fails throws its own failure and a target that reports none is
/// refused, both before any write.
async fn state_before_switch(
    control: &dyn SessionControl,
    level: Option<&str>,
) -> ControlResult<Option<SessionModelState>> {
    if level.is_none() {
        return Ok(None);
    }
    match control.get_model_state().await? {
        Some(previous) => Ok(Some(previous)),
        None => Err(refuse(
            "unsupported",
            "The target did not report a current model and thinking level to restore if the suffix fails.",
            "Retry when the target reports its active model and level, or switch the model without a thinking suffix.",
            Some(json!({ "reason": "model_state_unavailable" })),
        )),
    }
}

enum After {
    Read(SessionModelState),
    Unread(String),
}

async fn state_after_switch(control: &dyn SessionControl) -> After {
    match control.get_model_state().await {
        Ok(Some(state)) => After::Read(state),
        Ok(None) => After::Unread("model_state_unavailable".to_owned()),
        Err(error) => After::Unread(failure_detail(&error)),
    }
}

/// The holder's state could not be read after `set_model`: the switch may or may not have happened.
fn switch_uncertain(
    control: &dyn SessionControl,
    selected: &ThreadModel,
    level: Option<&str>,
    cause: &str,
) -> Value {
    let (thread, device) = control_identity(control);
    let mut details = serde_json::Map::new();
    details.insert("thread".into(), json!(thread));
    if let Some(device) = device {
        details.insert("device".into(), json!(device));
    }
    details.insert("reason".into(), json!("model_switch_unconfirmed"));
    details.insert("selected_model".into(), json!(selected));
    if let Some(level) = level {
        details.insert("requested_thinking_level".into(), json!(level));
    }
    details.insert("detail".into(), json!(cause));
    let mut failure = thread_tool_failure(
        "idempotency_uncertain",
        "The model switch was sent, but the target's model state could not be read back, so whether it took effect is unknown.",
        "Read the target's current model and thinking level before repeating; repeating the same switch is safe.",
        Some(Value::Object(details)),
    );
    failure.uncertain = Some(true);
    error_json(failure)
}

fn not_applied_message(reason: &str) -> &'static str {
    match reason {
        "unchanged" => "its state is the one it had before the call",
        "changed_elsewhere" => "its state changed in a way this call did not ask for",
        _ => "no switch to it is held",
    }
}

fn switch_not_applied(
    control: &dyn SessionControl,
    selected: &ThreadModel,
    level: Option<&str>,
    final_state: &SessionModelState,
    reason: &str,
    cause: Option<&str>,
) -> Value {
    let (thread, device) = control_identity(control);
    let mut details = serde_json::Map::new();
    details.insert("thread".into(), json!(thread));
    if let Some(device) = device {
        details.insert("device".into(), json!(device));
    }
    details.insert("reason".into(), json!(reason));
    details.insert("selected_model".into(), json!(selected));
    if let Some(level) = level {
        details.insert("requested_thinking_level".into(), json!(level));
    }
    details.insert("in_effect".into(), json!(in_effect(final_state)));
    if let Some(pending) = &final_state.pending_model {
        details.insert("pending".into(), json!({ "model": pending }));
    }
    if let Some(cause) = cause {
        details.insert("detail".into(), json!(cause));
    }
    error_json(thread_tool_failure(
        "not_applied",
        format!(
            "The switch to {}/{ } is not in effect: {}.",
            selected.provider,
            selected.id,
            not_applied_message(reason)
        ),
        "The request is not in effect; it is safe to repeat the call, or pick another model.",
        Some(Value::Object(details)),
    ))
}

fn switch_applied(
    control: &dyn SessionControl,
    selected: &ThreadModel,
    state: &SessionModelState,
) -> Value {
    let (thread, device) = control_identity(control);
    ok_json(&ThreadSetModelOk::Applied {
        thread,
        model: selected.clone(),
        in_effect: in_effect(state),
        device,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SwitchPart {
    Model,
    ThinkingLevel,
}

impl SwitchPart {
    fn as_str(self) -> &'static str {
        match self {
            Self::Model => "model",
            Self::ThinkingLevel => "thinking_level",
        }
    }
}

struct PartFacts {
    part: SwitchPart,
    asked: bool,
    before: Option<bool>,
    changing: bool,
}

struct LevelAttempt {
    refusal: Option<Value>,
    cause: Option<String>,
    rolled_back: bool,
    rollback_cause: Option<String>,
}

fn classify_switch(
    control: &dyn SessionControl,
    selected: &ThreadModel,
    level: Option<&str>,
    previous: Option<&SessionModelState>,
    final_state: &SessionModelState,
    attempt: &LevelAttempt,
) -> Value {
    let mut parts: Vec<PartFacts> = vec![PartFacts {
        part: SwitchPart::Model,
        asked: same_model(&final_state.model, selected),
        before: previous.map(|previous| same_model(&final_state.model, &previous.model)),
        changing: previous.is_none_or(|previous| !same_model(selected, &previous.model)),
    }];
    if let Some(level) = level {
        parts.push(PartFacts {
            part: SwitchPart::ThinkingLevel,
            asked: final_state.thinking_level == level,
            before: previous.map(|previous| final_state.thinking_level == previous.thinking_level),
            changing: previous.is_none_or(|previous| previous.thinking_level != level),
        });
    }
    // Success needs every asked part observed at its asked value, the ones it already had included: a part someone
    // else moved meanwhile makes the request not fully in effect.
    if parts.iter().all(|part| part.asked) {
        return switch_applied(control, selected, final_state);
    }
    let applied: Vec<SwitchPart> = parts
        .iter()
        .filter(|part| part.changing && part.asked)
        .map(|part| part.part)
        .collect();
    let not_in_effect: Vec<SwitchPart> = parts
        .iter()
        .filter(|part| !part.asked)
        .map(|part| part.part)
        .collect();
    let held_selected = final_state
        .pending_model
        .as_ref()
        .is_some_and(|pending| same_model(pending, selected));
    if held_selected && !parts[0].asked && parts.iter().all(|part| part.before != Some(false)) {
        let (thread, device) = control_identity(control);
        return ok_json(&ThreadSetModelOk::AfterCompaction {
            thread,
            model: selected.clone(),
            in_effect: in_effect(final_state),
            pending: ThreadPendingModelSwitch {
                model: selected.clone(),
                thinking_level: level.map(str::to_owned),
                thinking_level_sent: level.map(|_| false),
            },
            device,
        });
    }
    let cause = attempt
        .cause
        .as_deref()
        .or(attempt.rollback_cause.as_deref());
    // A plain switch reads no state before it: the confirmation read proves the request is not in effect, not
    // whether anything else moved.
    let Some(previous) = previous else {
        return switch_not_applied(control, selected, level, final_state, "not_compared", cause);
    };
    if !applied.is_empty() {
        let reason = if attempt.rolled_back {
            "rollback_incomplete"
        } else if not_in_effect.iter().any(|part| {
            parts
                .iter()
                .find(|candidate| candidate.part == *part)
                .is_some_and(|candidate| !candidate.changing)
        }) {
            "changed_elsewhere"
        } else {
            "thinking_level_unconfirmed"
        };
        let (thread, device) = control_identity(control);
        let mut details = serde_json::Map::new();
        details.insert("thread".into(), json!(thread));
        if let Some(device) = device {
            details.insert("device".into(), json!(device));
        }
        details.insert("reason".into(), json!(reason));
        details.insert(
            "partial".into(),
            json!({
                "applied": applied.iter().map(|part| part.as_str()).collect::<Vec<_>>(),
                "not_applied": not_in_effect.iter().map(|part| part.as_str()).collect::<Vec<_>>(),
                "in_effect": in_effect(final_state),
            }),
        );
        details.insert("previous_model".into(), json!(previous.model));
        details.insert(
            "previous_thinking_level".into(),
            json!(previous.thinking_level),
        );
        details.insert("selected_model".into(), json!(selected));
        if let Some(level) = level {
            details.insert("requested_thinking_level".into(), json!(level));
        }
        if let Some(cause) = cause {
            details.insert("detail".into(), json!(cause));
        }
        return error_json(thread_tool_failure(
            "partial_commit",
            format!(
                "The switch did not complete: {} took effect, {} did not.",
                applied
                    .iter()
                    .map(|part| part.as_str())
                    .collect::<Vec<_>>()
                    .join(" and "),
                not_in_effect
                    .iter()
                    .map(|part| part.as_str())
                    .collect::<Vec<_>>()
                    .join(" and ")
            ),
            "Read details.partial for what is in effect, then set what did not take effect again: the model with thread_set_model, the level with thread_set_reasoning (tool.thread_set_model() and tool.thread_set_reasoning() in an eval cell).",
            Some(Value::Object(details)),
        ));
    }
    let unchanged =
        parts.iter().all(|part| part.before == Some(true)) && final_state.pending_model.is_none();
    // The holder's typed refusal of the level, its rollback complete, stays that refusal: nothing changed and it
    // says why.
    if unchanged
        && let Some(refusal) = &attempt.refusal
        && refusal.get("kind").and_then(Value::as_str) == Some("error")
    {
        let mut refusal = refusal.clone();
        if let Some(details) = refusal
            .get_mut("error")
            .and_then(Value::as_object_mut)
            .and_then(|error| error.get_mut("details"))
            .and_then(Value::as_object_mut)
        {
            details.insert("in_effect".into(), json!(in_effect(final_state)));
        } else if let Some(error) = refusal.get_mut("error").and_then(Value::as_object_mut) {
            error.insert(
                "details".into(),
                json!({ "in_effect": in_effect(final_state) }),
            );
        }
        return refusal;
    }
    switch_not_applied(
        control,
        selected,
        level,
        final_state,
        if unchanged {
            "unchanged"
        } else {
            "changed_elsewhere"
        },
        cause,
    )
}

/// The level onto the selected model, now in effect. A refused or failed level rolls the switch back toward
/// `previous`: the model, unless something other than this call changed it meanwhile, then the level.
async fn apply_level_or_roll_back(
    control: &dyn SessionControl,
    selected: &ThreadModel,
    previous: &SessionModelState,
    level: &str,
) -> LevelAttempt {
    match apply_thinking_level_value(control, level).await {
        Ok(None) => LevelAttempt {
            refusal: None,
            cause: None,
            rolled_back: false,
            rollback_cause: None,
        },
        Ok(Some(refusal)) => {
            let rollback_cause =
                restore_model_state_value(control, selected, previous, level).await;
            LevelAttempt {
                refusal: Some(refusal),
                cause: None,
                rolled_back: true,
                rollback_cause,
            }
        }
        Err(error) => {
            let cause = failure_detail(&error);
            let rollback_cause =
                restore_model_state_value(control, selected, previous, level).await;
            LevelAttempt {
                refusal: None,
                cause: Some(cause),
                rolled_back: true,
                rollback_cause,
            }
        }
    }
}

async fn settle_model_switch(
    control: &dyn SessionControl,
    selected: ThreadModel,
    previous: Option<SessionModelState>,
    level: Option<String>,
) -> ControlResult<Value> {
    let after = state_after_switch(control).await;
    let after = match after {
        After::Read(state) => state,
        After::Unread(cause) => {
            return Ok(switch_uncertain(
                control,
                &selected,
                level.as_deref(),
                &cause,
            ));
        }
    };
    if level.is_none() || previous.is_none() || !same_model(&after.model, &selected) {
        let attempt = LevelAttempt {
            refusal: None,
            cause: None,
            rolled_back: false,
            rollback_cause: None,
        };
        return Ok(classify_switch(
            control,
            &selected,
            level.as_deref(),
            previous.as_ref(),
            &after,
            &attempt,
        ));
    }
    let previous = previous.expect("checked");
    let level = level.expect("checked");
    let attempt = apply_level_or_roll_back(control, &selected, &previous, &level).await;
    let final_state = state_after_switch(control).await;
    let final_state = match final_state {
        After::Read(state) => state,
        After::Unread(cause) => {
            return Ok(switch_uncertain(control, &selected, Some(&level), &cause));
        }
    };
    Ok(classify_switch(
        control,
        &selected,
        Some(&level),
        Some(&previous),
        &final_state,
        &attempt,
    ))
}

fn match_for_set(
    catalog: &[ModelChoice],
    model: &str,
    provider: Option<&str>,
) -> Result<(ModelChoice, Option<String>), Box<crate::thread::errors::ThreadToolFailure>> {
    let matched = match_model_with_thinking(catalog, model, provider)?;
    Ok((matched.model, matched.thinking_level))
}

/// One matching rule on the thread's own catalog. A catalog the control holds decides only an exact provider/id, at
/// once; any other pattern is matched against a fresh catalog. A set the engine refuses is answered as a fresh
/// catalog answers it: its own miss, the model it matches set, or the set's refusal when it matches the same model.
pub async fn set_model_on(
    control: &dyn SessionControl,
    model: &str,
    provider: Option<&str>,
) -> ControlResult<Value> {
    if let Some(failure) = model_pattern_failure(model) {
        return Ok(error_json(failure));
    }
    let first = control.get_available_models(false).await?;
    let matched = match (first.held, exact_model(&first.models, model, provider)) {
        (true, Some(held)) => Ok((held, None)),
        (true, None) => {
            let fresh = control.get_available_models(true).await?;
            match_for_set(&fresh.models, model, provider)
        }
        (false, _) => match_for_set(&first.models, model, provider),
    };
    let (chosen, mut thinking_level) = match matched {
        Ok(found) => found,
        Err(failure) => return Ok(error_json(*failure)),
    };
    let mut previous = state_before_switch(control, thinking_level.as_deref()).await?;
    let selected = match control
        .set_model(chosen.provider.clone(), chosen.id.clone())
        .await
    {
        Ok(selected) => selected,
        Err(error) => {
            let Some(refusal) = error.refusal() else {
                return Err(error);
            };
            if refusal.code.as_str() == "idempotency_uncertain" {
                return Err(error);
            }
            let Ok(fresh) = control.get_available_models(true).await else {
                return Err(error);
            };
            let (rematched, rematched_thinking) =
                match match_for_set(&fresh.models, model, provider) {
                    Ok(found) => found,
                    Err(failure) => return Ok(error_json(*failure)),
                };
            if rematched.provider == chosen.provider && rematched.id == chosen.id {
                return Err(error);
            }
            match state_before_switch(control, rematched_thinking.as_deref()).await {
                Ok(state) => previous = state,
                Err(state_error) => {
                    let state_unavailable = state_error
                        .refusal()
                        .and_then(|refusal| refusal.details.as_ref())
                        .and_then(|details| details.get("reason"))
                        .and_then(Value::as_str)
                        == Some("model_state_unavailable");
                    if state_unavailable {
                        return Err(error);
                    }
                    return Err(state_error);
                }
            }
            thinking_level = rematched_thinking;
            control.set_model(rematched.provider, rematched.id).await?
        }
    };
    settle_model_switch(control, selected, previous, thinking_level).await
}
