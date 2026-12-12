use crate::store::{PanelChildStatus, PanelChildUpdate};
use senpi_task::state::recovery_presentation::{
    RecoveryRecord, RecoveryState, recovery_presentation,
};
use senpi_task::state::{EffectiveModelRecord, ResolvedModelRecord};
use senpi_task::status_line::{StatusTargetInput, format_task_model};
use serde::Deserialize;

#[derive(Deserialize)]
pub struct PanelTaskRecord {
    pub task_id: String,
    pub status: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub terminal_at: Option<String>,
    pub parent_session_id: Option<String>,
    pub task_summary: Option<String>,
    pub description: Option<String>,
    pub name: Option<String>,
    pub category: Option<String>,
    pub agent_type: Option<String>,
    /// The planned model string, the resolved plan, and the model the child actually runs on (#10705).
    pub model: Option<String>,
    pub resolved_model: Option<ResolvedModelRecord>,
    pub effective_model: Option<EffectiveModelRecord>,
    pub failure_kind: Option<String>,
    pub error_message: Option<String>,
    pub suspension_reason: Option<String>,
    pub revival_deferred_reason: Option<String>,
    pub residency_state: Option<String>,
    pub runner_kind: Option<String>,
    pub execution_mode: Option<String>,
    pub run_stats: Option<PanelTaskRunStats>,
}
#[derive(Deserialize)]
pub struct PanelTaskRunStats {
    pub turns: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

pub fn panel_child_from_record(record: &PanelTaskRecord) -> PanelChildUpdate {
    let mut status = match record.status.as_str() {
        "running" => PanelChildStatus::Running,
        "completed" => PanelChildStatus::Finished,
        "error" | "lost" => PanelChildStatus::Failed,
        "cancelled" | "interrupted" => PanelChildStatus::Cancelled,
        _ => PanelChildStatus::Queued,
    };
    let recovery = recovery_presentation(&RecoveryRecord {
        status: &record.status,
        residency_state: record.residency_state.as_deref(),
        suspension_reason: record.suspension_reason.as_deref(),
        revival_deferred_reason: record.revival_deferred_reason.as_deref(),
        failure_kind: record.failure_kind.as_deref(),
        error_message: record.error_message.as_deref(),
    });
    let parked_reason = recovery.map(|recovery| {
        status = match recovery.state {
            RecoveryState::Ending => PanelChildStatus::Ending,
            RecoveryState::Resuming => PanelChildStatus::Resuming,
        };
        recovery.cause
    });
    let name = [
        &record.task_summary,
        &record.description,
        &record.name,
        &record.agent_type,
    ]
    .into_iter()
    .filter_map(|value| value.as_deref())
    .map(str::trim)
    .find(|value| !value.is_empty())
    .unwrap_or(&record.task_id)
    .to_owned();
    let timestamp = |value: Option<&str>| {
        value
            .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
            .and_then(|value| u64::try_from(value.timestamp_millis()).ok())
    };
    // The model the child actually runs on, so a fallback hop shows the fallback, not the plan.
    let model = format_task_model(&StatusTargetInput {
        resolved_model: record.resolved_model.as_ref(),
        effective_model: record.effective_model.as_ref(),
        model: record.model.as_deref(),
        ..Default::default()
    });
    PanelChildUpdate {
        id: record.task_id.clone(),
        name: Some(name),
        category: record.category.clone(),
        model,
        status: Some(status),
        parked_reason,
        host: match record.runner_kind.as_deref() {
            Some("host-session") => Some("daemon session".into()),
            Some("child-process") => Some("child process".into()),
            _ => record.execution_mode.clone(),
        },
        started_at: Some(
            timestamp(record.started_at.as_deref())
                .or_else(|| timestamp(Some(&record.created_at)))
                .unwrap_or(0),
        ),
        finished_at: timestamp(record.terminal_at.as_deref()),
        turns: record.run_stats.as_ref().and_then(|stats| stats.turns),
        tokens: record
            .run_stats
            .as_ref()
            .and_then(|stats| stats.total_tokens),
        cost: record.run_stats.as_ref().and_then(|stats| stats.cost_usd),
        ..Default::default()
    }
}

pub fn panel_children_from_records(
    records: &[PanelTaskRecord],
    session: Option<&str>,
) -> Vec<PanelChildUpdate> {
    let Some(session) = session.filter(|session| !session.is_empty()) else {
        return Vec::new();
    };
    records
        .iter()
        .filter(|record| record.parent_session_id.as_deref() == Some(session))
        .map(panel_child_from_record)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_child_that_fell_back_off_its_planned_model_shows_the_model_it_runs_on() {
        let record: PanelTaskRecord = serde_json::from_value(serde_json::json!({
            "task_id":"child","status":"running","created_at":"2026-10-20T00:00:00Z",
            "parent_session_id":"parent","category":"unspecified-high",
            "model":"anthropic/claude-opus-5-5",
            "resolved_model":{
                "provider":"anthropic","model_id":"claude-opus-5-5","display":"claude-opus-5-5",
                "reasoning":"max","source":"category"
            },
            "effective_model":{
                "provider":"apitopia","model_id":"glm-5.3","display":"glm-5.3","source":"fallback"
            }
        }))
        .expect("record");
        let child = panel_child_from_record(&record);
        assert_eq!(child.category.as_deref(), Some("unspecified-high"));
        assert_eq!(child.model.as_deref(), Some("apitopia/glm-5.3"));

        let planned: PanelTaskRecord = serde_json::from_value(serde_json::json!({
            "task_id":"child","status":"running","created_at":"2026-10-20T00:00:00Z",
            "model":"openai/gpt-6.2-sol"
        }))
        .expect("record");
        assert_eq!(
            panel_child_from_record(&planned).model.as_deref(),
            Some("openai/gpt-6.2-sol")
        );
        let unknown: PanelTaskRecord = serde_json::from_value(serde_json::json!({
            "task_id":"child","status":"running","created_at":"2026-10-20T00:00:00Z","category":"quick"
        }))
        .expect("record");
        assert!(panel_child_from_record(&unknown).model.is_none());
    }

    #[test]
    fn detached_children_are_parked_and_scoped_to_their_parent() {
        let mut record:PanelTaskRecord=serde_json::from_value(serde_json::json!({
            "task_id":"child","status":"running","created_at":"2026-10-20T00:00:00Z",
            "parent_session_id":"parent","residency_state":"persisted_only","runner_kind":"host-session"
        })).expect("record");
        let child = panel_child_from_record(&record);
        assert_eq!(child.status, Some(PanelChildStatus::Resuming));
        assert_eq!(
            child.parked_reason.as_deref(),
            Some("parent session restarted")
        );
        assert_eq!(child.host.as_deref(), Some("daemon session"));
        record.suspension_reason = Some("host_incompatible".into());
        assert_eq!(
            panel_child_from_record(&record).status,
            Some(PanelChildStatus::Ending)
        );
        record.status = "completed".into();
        assert_eq!(
            panel_child_from_record(&record).status,
            Some(PanelChildStatus::Finished)
        );
        assert!(panel_child_from_record(&record).parked_reason.is_none());
        assert!(panel_children_from_records(std::slice::from_ref(&record), None).is_empty());
        assert!(
            panel_children_from_records(std::slice::from_ref(&record), Some("other")).is_empty()
        );
        assert_eq!(
            panel_children_from_records(&[record], Some("parent")).len(),
            1
        );
    }
}
