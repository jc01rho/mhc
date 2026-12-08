use std::sync::LazyLock;

use indexmap::IndexSet;
use regex::Regex;

use crate::latest_models::LATEST_MODEL_BY_FAMILY;
use crate::model_resolution_pipeline::FuzzyMatchFn;

#[expect(clippy::expect_used, reason = "static regex literals are valid")]
fn family_patterns() -> &'static [(&'static str, Regex)] {
    static PATTERNS: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
        [
            (
                "claudeOpus",
                r"^claude-opus-([0-9]{1,2})(?:[.-]([0-9]{1,2}))?$",
            ),
            (
                "claudeSonnet",
                r"^claude-sonnet-([0-9]{1,2})(?:[.-]([0-9]{1,2}))?$",
            ),
            (
                "claudeHaiku",
                r"^claude-haiku-([0-9]{1,2})(?:[.-]([0-9]{1,2}))?$",
            ),
            (
                "claudeFable",
                r"^claude-fable-([0-9]{1,2})(?:[.-]([0-9]{1,2}))?$",
            ),
            ("gptAstra", r"^gpt-([0-9]{1,2})(?:\.([0-9]{1,2}))?-astra$"),
            ("gptSol", r"^gpt-([0-9]{1,2})(?:\.([0-9]{1,2}))?-sol$"),
            (
                "gptSolFast",
                r"^gpt-([0-9]{1,2})(?:\.([0-9]{1,2}))?-sol-fast$",
            ),
            (
                "gptLunaFast",
                r"^gpt-([0-9]{1,2})(?:\.([0-9]{1,2}))?-luna-fast$",
            ),
            ("glm", r"^glm-([0-9]{1,2})(?:\.([0-9]{1,2}))?$"),
            ("glmFlash", r"^glm-([0-9]{1,2})(?:\.([0-9]{1,2}))?-flash$"),
            ("kimi", r"^(?:kimi-)?k([0-9]{1,2})(?:\.([0-9]{1,2}))?-pro$"),
            (
                "geminiPro",
                r"^gemini-([0-9]{1,2})(?:\.([0-9]{1,2}))?-argon$",
            ),
        ]
        .into_iter()
        .map(|(family, pattern)| (family, Regex::new(pattern).expect("valid family regex")))
        .collect()
    });
    &PATTERNS
}

fn bare_model_id(model: &str) -> String {
    model.rsplit('/').next().unwrap_or_default().to_lowercase()
}

fn family_version(pattern: &Regex, model: &str) -> Option<(u32, u32)> {
    let bare = bare_model_id(model);
    let captures = pattern.captures(&bare)?;
    let major = captures.get(1)?.as_str().parse().ok()?;
    let minor = captures
        .get(2)
        .map_or(Some(0), |value| value.as_str().parse().ok())?;
    Some((major, minor))
}

#[must_use]
pub fn newest_family_model_on_provider<M: AsRef<str>>(
    rung_model: &str,
    provider: &str,
    available: impl IntoIterator<Item = M>,
) -> Option<String> {
    let bare = bare_model_id(rung_model);
    let (family, _) = LATEST_MODEL_BY_FAMILY
        .iter()
        .find(|(_, latest)| *latest == bare)?;
    let (_, pattern) = family_patterns().iter().find(|(name, _)| name == family)?;
    let floor = family_version(pattern, rung_model)?;
    let prefix = format!("{provider}/");
    let mut newest: Option<(String, (u32, u32))> = None;

    for model in available {
        let model = model.as_ref();
        let Some(id) = model.strip_prefix(&prefix) else {
            continue;
        };
        let Some(version) = family_version(pattern, id) else {
            continue;
        };
        if version < floor {
            continue;
        }
        if newest
            .as_ref()
            .is_none_or(|(_, current)| version > *current)
        {
            newest = Some((model.to_string(), version));
        }
    }
    newest.map(|(model, _)| model)
}

#[must_use]
pub fn match_fallback_rung_on_provider(
    rung_model: &str,
    provider: &str,
    available: &IndexSet<String>,
    candidate_model_ids: &[String],
    fuzzy_match: FuzzyMatchFn,
) -> Option<String> {
    if let Some(newest) = newest_family_model_on_provider(rung_model, provider, available) {
        return Some(newest);
    }
    let provider_scope = [provider.to_string()];
    for model_id in candidate_model_ids {
        let target = format!("{provider}/{model_id}");
        if let Some(found) = fuzzy_match(&target, available, Some(&provider_scope)) {
            return Some(found);
        }
    }
    None
}
