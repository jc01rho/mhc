use super::types::CapabilitySource;
use super::types::ModelCapabilities;
use super::types::RegistryModelFacts;
use super::types::ResolutionMode;
use super::types::VariantsSource;

pub(super) fn apply_registry_model_facts(
    mut capabilities: ModelCapabilities,
    facts: Option<&RegistryModelFacts>,
) -> ModelCapabilities {
    let Some(facts) = facts else {
        return capabilities;
    };
    let mut applied = false;
    if let Some(context_window) = facts.context_window {
        capabilities.context_window = Some(context_window);
        capabilities.diagnostics.context_window = CapabilitySource::Registry;
        applied = true;
    }
    if let Some(max_output_tokens) = facts.max_output_tokens {
        capabilities.max_output_tokens = Some(max_output_tokens);
        capabilities.diagnostics.max_output_tokens = CapabilitySource::Registry;
        applied = true;
    }
    if let Some(reasoning) = facts.reasoning {
        capabilities.reasoning = Some(reasoning);
        capabilities.supports_thinking = Some(reasoning);
        capabilities.diagnostics.reasoning = CapabilitySource::Registry;
        capabilities.diagnostics.supports_thinking = CapabilitySource::Registry;
        applied = true;
    }
    if let Some(levels) = &facts.thinking_levels {
        capabilities.variants = (!levels.is_empty()).then(|| levels.clone());
        capabilities.diagnostics.variants = VariantsSource::Registry;
        applied = true;
    }
    if applied {
        capabilities.diagnostics.resolution_mode = ResolutionMode::RegistryBacked;
    }
    capabilities
}
