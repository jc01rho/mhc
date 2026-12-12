//! Port of `claim-receipt/runtime.ts`: evaluate one finished answer.
//!
//! The upstream sidecar packaging comments are JS-only; the orchestration itself is native.

use serde_json::Value;

use std::path::Path;

use crate::classify::classify_claims;
use crate::evidence::{build_timeline_with, content_text};
use crate::invocations::{NO_CHECK_SCRIPT, ProjectScripts};
use crate::r#match::{ClaimVerdict, is_flagged, match_claims};

/// Every verdict for the answer plus the unsupported ones.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AnswerVerdicts {
    pub verdicts: Vec<ClaimVerdict>,
    pub flagged: Vec<ClaimVerdict>,
}

/// Classifies the answer's text, builds the branch timeline and matches the two. A claim-free
/// answer has nothing to evaluate.
#[must_use]
pub fn evaluate_answer(
    branch: &[Value],
    answer_at: f64,
    content: &Value,
) -> Option<AnswerVerdicts> {
    evaluate_answer_with(branch, answer_at, content, NO_CHECK_SCRIPT)
}

/// [`evaluate_answer`] with project script knowledge (omo aad1face3c).
#[must_use]
pub fn evaluate_answer_with(
    branch: &[Value],
    answer_at: f64,
    content: &Value,
    project: ProjectScripts,
) -> Option<AnswerVerdicts> {
    let claims = classify_claims(&content_text(content));
    if claims.is_empty() {
        return None;
    }
    let verdicts = match_claims(&build_timeline_with(branch, project), &claims, answer_at);
    let flagged = verdicts
        .iter()
        .filter(|verdict| is_flagged(verdict))
        .cloned()
        .collect();
    Some(AnswerVerdicts { verdicts, flagged })
}

/// Whether the nearest `package.json` at or above `cwd` defines a `check`
/// script, which a plain `bun check` runs instead of the type checker
/// (omo aad1face3c). No readable manifest means no script.
#[must_use]
pub fn project_scripts(cwd: impl AsRef<Path>) -> ProjectScripts {
    let cwd = cwd.as_ref();
    let mut dir = Some(cwd);
    while let Some(current) = dir {
        let manifest = current.join("package.json");
        if let Ok(text) = std::fs::read_to_string(&manifest) {
            let has = serde_json::from_str::<Value>(&text)
                .ok()
                .and_then(|doc| {
                    doc.get("scripts")
                        .and_then(Value::as_object)
                        .and_then(|scripts| scripts.get("check"))
                        .cloned()
                })
                .is_some_and(|check| check.is_string());
            return ProjectScripts {
                has_check_script: has,
            };
        }
        dir = current.parent();
    }
    NO_CHECK_SCRIPT
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::r#match::ClaimStatus;

    fn entries() -> Vec<Value> {
        serde_json::json!([
            {
                "type": "message",
                "id": "u",
                "message": { "role": "user", "content": [{ "type": "text", "text": "fix it" }] }
            },
            {
                "type": "message",
                "id": "a",
                "message": { "role": "assistant", "content": [{ "type": "text", "text": "All tests pass." }] }
            }
        ])
        .as_array()
        .cloned()
        .unwrap_or_default()
    }

    #[test]
    fn an_unsupported_claim_is_flagged_and_a_claim_free_answer_is_not_evaluated() {
        let branch = entries();
        let content = serde_json::json!([{ "type": "text", "text": "All tests pass." }]);
        let evaluated = evaluate_answer(&branch, 1.0, &content).expect("evaluated");
        assert_eq!(evaluated.verdicts.len(), 1);
        assert_eq!(evaluated.flagged.len(), 1);
        assert_eq!(evaluated.verdicts[0].status, ClaimStatus::Unsupported);

        let prose =
            serde_json::json!([{ "type": "text", "text": "Here is the summary you asked for." }]);
        assert!(evaluate_answer(&branch, 1.0, &prose).is_none());
    }
}
