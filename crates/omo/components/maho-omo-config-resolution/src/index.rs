use omo_config_core::{
    LoadOmoConfigOptions, LoadOmoConfigResult, ModelReferenceDiagnostic, OmoConfigDiagnostic,
    load_omo_config, resolve_model_references,
};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SenpiConfigDiagnostic {
    Config(OmoConfigDiagnostic),
    Model(ModelReferenceDiagnostic),
}

pub struct SenpiOmoConfigResult {
    pub loaded: LoadOmoConfigResult,
    pub config: Value,
    pub diagnostics: Vec<SenpiConfigDiagnostic>,
}

pub fn load_senpi_omo_config(mut options: LoadOmoConfigOptions<'_>) -> SenpiOmoConfigResult {
    options.harness = Some("senpi".into());
    let loaded = load_omo_config(&options);
    let resolved = resolve_model_references(&Value::Object(loaded.config.clone()));
    let diagnostics = loaded
        .diagnostics
        .iter()
        .cloned()
        .map(SenpiConfigDiagnostic::Config)
        .chain(
            resolved
                .diagnostics
                .into_iter()
                .map(SenpiConfigDiagnostic::Model),
        )
        .chain(
            unresolvable_agent_model_diagnostics(&resolved.view)
                .into_iter()
                .map(SenpiConfigDiagnostic::Model),
        )
        .collect();
    SenpiOmoConfigResult {
        loaded,
        config: resolved.view,
        diagnostics,
    }
}

// Native resolves an agent model only as `provider/model` (senpi-task agent-model-registry parseModel);
// a bare id that is not a `models` catalog key is skipped there, and the builtin chain runs instead (#11763).
// Catalog keys are already expanded in `view`, so any bare id left here is one Native will ignore.
fn unresolvable_agent_model_diagnostics(view: &Value) -> Vec<ModelReferenceDiagnostic> {
    let Some(agents) = view.get("agents").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut diagnostics = Vec::new();
    for (name, definition) in agents {
        let Some(definition) = definition.as_object() else {
            continue;
        };
        if let Some(model) = definition.get("model").and_then(Value::as_str)
            && !is_provider_model(model)
        {
            diagnostics.push(bare_agent_model(&format!("agents.{name}.model"), model));
        }
        if let Some(models) = definition.get("models").and_then(Value::as_array) {
            for (index, entry) in models.iter().enumerate() {
                let model = match entry {
                    Value::String(model) => Some(model.as_str()),
                    _ => entry.get("model").and_then(Value::as_str),
                };
                if let Some(model) = model.filter(|model| !is_provider_model(model)) {
                    diagnostics.push(bare_agent_model(
                        &format!("agents.{name}.models.{index}"),
                        model,
                    ));
                }
            }
        }
    }
    diagnostics
}

fn is_provider_model(model: &str) -> bool {
    model
        .find('/')
        .is_some_and(|separator| separator > 0 && separator < model.len() - 1)
}

fn bare_agent_model(path: &str, model: &str) -> ModelReferenceDiagnostic {
    ModelReferenceDiagnostic {
        kind: "validation",
        path: path.to_string(),
        message: format!(
            "{path}: \"{model}\" is ignored because it names no provider; write it as provider/model (for example anthropic/{model}) or as a key of `models`."
        ),
    }
}
