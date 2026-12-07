//! Port of `packages/memory-core/src/reflection/park.ts`.

use serde::{Deserialize, Serialize, Serializer};
use serde_json::Value;

use crate::support::time::{format_rfc3339_millis, parse_rfc3339};

use super::machine::{DreamOrigin, ReflectionRequest, ReflectionTrigger};

pub const REFLECTION_PARK_NON_RETRYABLE_STREAK: f64 = 3.0;
pub const REFLECTION_PARK_RETRYABLE_STREAK: f64 = 6.0;
pub const REFLECTION_PARK_PROBE_INTERVAL_MS: i64 = 6 * 60 * 60_000;
pub const REFLECTION_PARK_DETAIL_MAX_CHARS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflectionFailureSignal {
    pub fingerprint: String,
    pub retryable: bool,
    pub definitive: bool,
    pub reason: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReflectionParkFailure {
    pub run_id: String,
    pub at: String,
    pub fingerprint: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReflectionParkState {
    pub version: u8,
    #[serde(serialize_with = "serialize_streak")]
    pub streak: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_failure_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<ReflectionParkFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parked_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_probe_at: Option<String>,
}

impl Default for ReflectionParkState {
    fn default() -> Self {
        Self {
            version: 1,
            streak: 0.0,
            first_failure_at: None,
            last_failure: None,
            parked_at: None,
            last_probe_at: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReflectionParkGate {
    Open,
    Probe,
    Parked { next_probe_at: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReflectionParkStateError(pub &'static str);

impl std::fmt::Display for ReflectionParkStateError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.0)
    }
}

impl std::error::Error for ReflectionParkStateError {}

pub fn empty_reflection_park_state() -> ReflectionParkState {
    ReflectionParkState::default()
}

pub fn is_reflection_parked(state: &ReflectionParkState) -> bool {
    state.parked_at.is_some()
}

pub fn clear_reflection_park() -> ReflectionParkState {
    ReflectionParkState::default()
}

pub fn is_automatic_reflection_request(request: &ReflectionRequest) -> bool {
    match request.trigger {
        ReflectionTrigger::Manual => false,
        ReflectionTrigger::Dream => request.origin != Some(DreamOrigin::Manual),
        ReflectionTrigger::StepCount | ReflectionTrigger::Compaction => true,
    }
}

pub fn apply_reflection_park_failure(
    state: &ReflectionParkState,
    run_id: &str,
    at: &str,
    failure: &ReflectionFailureSignal,
) -> ReflectionParkState {
    let streak = state.streak + 1.0;
    let threshold = if failure.definitive {
        1.0
    } else if failure.retryable {
        REFLECTION_PARK_RETRYABLE_STREAK
    } else {
        REFLECTION_PARK_NON_RETRYABLE_STREAK
    };
    let parked_at = state
        .parked_at
        .clone()
        .or_else(|| (streak >= threshold).then(|| at.to_owned()));
    let detail = failure.detail.as_ref().map(|text| {
        let mut units = 0;
        text.chars()
            .take_while(|character| {
                units += character.len_utf16();
                units <= REFLECTION_PARK_DETAIL_MAX_CHARS
            })
            .collect()
    });
    ReflectionParkState {
        version: 1,
        streak,
        first_failure_at: Some(
            state
                .first_failure_at
                .clone()
                .unwrap_or_else(|| at.to_owned()),
        ),
        last_failure: Some(ReflectionParkFailure {
            run_id: run_id.to_owned(),
            at: at.to_owned(),
            fingerprint: failure.fingerprint.clone(),
            retryable: failure.retryable,
            reason: failure.reason.clone(),
            detail,
        }),
        parked_at,
        last_probe_at: state.last_probe_at.clone(),
    }
}

pub fn gate_reflection_request(
    state: &ReflectionParkState,
    request: &ReflectionRequest,
    now: &str,
) -> Result<ReflectionParkGate, ReflectionParkStateError> {
    let Some(parked_at) = state.parked_at.as_deref() else {
        return Ok(ReflectionParkGate::Open);
    };
    if !is_automatic_reflection_request(request) {
        return Ok(ReflectionParkGate::Open);
    }
    let last = state.last_probe_at.as_deref().unwrap_or(parked_at);
    let next = parse_rfc3339(last)
        .and_then(|millis| millis.checked_add(REFLECTION_PARK_PROBE_INTERVAL_MS))
        .ok_or(ReflectionParkStateError(
            "Invalid reflection park timestamp",
        ))?;
    let now = parse_rfc3339(now).ok_or(ReflectionParkStateError(
        "Invalid reflection probe timestamp",
    ))?;
    if now >= next {
        Ok(ReflectionParkGate::Probe)
    } else {
        Ok(ReflectionParkGate::Parked {
            next_probe_at: format_rfc3339_millis(next),
        })
    }
}

pub fn mark_reflection_probe(state: &ReflectionParkState, now: &str) -> ReflectionParkState {
    ReflectionParkState {
        last_probe_at: Some(now.to_owned()),
        ..state.clone()
    }
}

pub fn parse_reflection_park_state(
    value: &Value,
) -> Result<ReflectionParkState, ReflectionParkStateError> {
    let object = value
        .as_object()
        .ok_or(ReflectionParkStateError("Invalid reflection park state"))?;
    if object.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err(ReflectionParkStateError("Invalid reflection park state"));
    }
    let streak = object
        .get("streak")
        .and_then(Value::as_f64)
        .filter(|streak| streak.is_finite() && *streak >= 0.0 && streak.fract() == 0.0)
        .ok_or(ReflectionParkStateError("Invalid reflection park streak"))?;
    let first_failure_at = optional_timestamp(object.get("firstFailureAt"))?;
    let parked_at = optional_timestamp(object.get("parkedAt"))?;
    let last_probe_at = optional_timestamp(object.get("lastProbeAt"))?;
    let last_failure = object.get("lastFailure").map(parse_failure).transpose()?;
    Ok(ReflectionParkState {
        version: 1,
        streak,
        first_failure_at,
        last_failure,
        parked_at,
        last_probe_at,
    })
}

fn parse_failure(value: &Value) -> Result<ReflectionParkFailure, ReflectionParkStateError> {
    let object = value
        .as_object()
        .ok_or(ReflectionParkStateError("Invalid reflection park failure"))?;
    let run_id = required_string(object.get("runId"))?;
    let fingerprint = required_string(object.get("fingerprint"))?;
    let retryable = object
        .get("retryable")
        .and_then(Value::as_bool)
        .ok_or(ReflectionParkStateError("Invalid reflection park failure"))?;
    let at = optional_timestamp(object.get("at"))?.ok_or(ReflectionParkStateError(
        "Invalid reflection park failure timestamp",
    ))?;
    let reason = optional_string(object.get("reason"))?;
    let detail = optional_string(object.get("detail"))?;
    Ok(ReflectionParkFailure {
        run_id,
        at,
        fingerprint,
        retryable,
        reason,
        detail,
    })
}

fn required_string(value: Option<&Value>) -> Result<String, ReflectionParkStateError> {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or(ReflectionParkStateError("Invalid reflection park failure"))
}

fn optional_string(value: Option<&Value>) -> Result<Option<String>, ReflectionParkStateError> {
    value.map(|value| required_string(Some(value))).transpose()
}

fn optional_timestamp(value: Option<&Value>) -> Result<Option<String>, ReflectionParkStateError> {
    let timestamp = optional_string(value)?;
    if timestamp
        .as_deref()
        .is_some_and(|timestamp| parse_rfc3339(timestamp).is_none())
    {
        return Err(ReflectionParkStateError(
            "Invalid reflection park timestamp",
        ));
    }
    Ok(timestamp)
}

fn serialize_streak<S>(streak: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    match format!("{streak:.0}").parse::<u64>() {
        Ok(value) => serializer.serialize_u64(value),
        Err(_) => serializer.serialize_f64(*streak),
    }
}

#[cfg(test)]
#[path = "park_tests.rs"]
mod tests;
