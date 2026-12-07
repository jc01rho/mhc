use model_core::CapabilitySource;
use model_core::GetModelCapabilitiesInput;
use model_core::ModelCapabilitiesSnapshot;
use model_core::ModelCapabilitiesSnapshotEntry;
use model_core::RegistryModelFacts;
use model_core::ResolutionMode;
use model_core::SnapshotLimit;
use model_core::VariantsSource;
use model_core::get_model_capabilities;
use serde_json::json;

fn snapshot() -> ModelCapabilitiesSnapshot {
    ModelCapabilitiesSnapshot {
        generated_at: "2026-12-01T00:00:00.000Z".to_string(),
        source_url: "https://models.dev/api.json".to_string(),
        models: [(
            "claude-opus-4-7".to_string(),
            ModelCapabilitiesSnapshotEntry {
                id: "claude-opus-4-7".to_string(),
                family: Some("claude-opus".to_string()),
                reasoning: Some(true),
                limit: Some(SnapshotLimit {
                    context: Some(1_000_000),
                    output: Some(128_000),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )]
        .into_iter()
        .collect(),
    }
}

#[test]
fn registry_facts_describe_an_unknown_model() {
    let snapshot = snapshot();
    let facts = RegistryModelFacts {
        context_window: Some(400_000),
        max_output_tokens: Some(64_000),
        reasoning: Some(true),
        thinking_levels: Some(crate::support::strings(&["low", "medium", "high", "xhigh"])),
    };

    let result = get_model_capabilities(GetModelCapabilitiesInput {
        provider_id: "acme",
        model_id: "nova-9",
        bundled_snapshot: Some(&snapshot),
        registry_model: Some(&facts),
        ..Default::default()
    });

    assert_eq!(result.context_window, Some(400_000));
    assert_eq!(result.max_output_tokens, Some(64_000));
    assert_eq!(result.reasoning, Some(true));
    assert_eq!(result.supports_thinking, Some(true));
    assert_eq!(result.variants, facts.thinking_levels);
    assert_eq!(
        result.diagnostics.resolution_mode,
        ResolutionMode::RegistryBacked
    );
    assert_eq!(
        result.diagnostics.context_window,
        CapabilitySource::Registry
    );
    assert_eq!(
        result.diagnostics.max_output_tokens,
        CapabilitySource::Registry
    );
    assert_eq!(result.diagnostics.reasoning, CapabilitySource::Registry);
    assert_eq!(
        result.diagnostics.supports_thinking,
        CapabilitySource::Registry
    );
    assert_eq!(result.diagnostics.variants, VariantsSource::Registry);
}

#[test]
fn registry_false_and_empty_levels_override_runtime_and_snapshot() {
    let snapshot = snapshot();
    let facts = RegistryModelFacts {
        context_window: Some(200_000),
        max_output_tokens: Some(32_000),
        reasoning: Some(false),
        thinking_levels: Some(Vec::new()),
    };
    let runtime = json!({"variants": ["high"], "reasoning": true});

    let result = get_model_capabilities(GetModelCapabilitiesInput {
        provider_id: "anthropic",
        model_id: "claude-opus-4-7",
        bundled_snapshot: Some(&snapshot),
        registry_model: Some(&facts),
        runtime_model: Some(&runtime),
        ..Default::default()
    });

    assert_eq!(result.context_window, Some(200_000));
    assert_eq!(result.max_output_tokens, Some(32_000));
    assert_eq!(result.reasoning, Some(false));
    assert_eq!(result.supports_thinking, Some(false));
    assert_eq!(result.variants, None);
    assert_eq!(result.diagnostics.variants, VariantsSource::Registry);
}

#[test]
fn absent_registry_facts_preserve_snapshot_values_and_sources() {
    let snapshot = snapshot();
    let empty_facts = RegistryModelFacts::default();
    for registry_model in [None, Some(&empty_facts)] {
        let result = get_model_capabilities(GetModelCapabilitiesInput {
            provider_id: "anthropic",
            model_id: "claude-opus-4-7",
            bundled_snapshot: Some(&snapshot),
            registry_model,
            ..Default::default()
        });

        assert_eq!(result.context_window, Some(1_000_000));
        assert_eq!(result.max_output_tokens, Some(128_000));
        assert_eq!(result.reasoning, Some(true));
        assert_eq!(
            result.diagnostics.resolution_mode,
            ResolutionMode::SnapshotBacked
        );
        assert_eq!(
            result.diagnostics.context_window,
            CapabilitySource::BundledSnapshot
        );
        assert_eq!(
            result.diagnostics.max_output_tokens,
            CapabilitySource::BundledSnapshot
        );
    }
}

#[test]
fn partial_registry_facts_leave_unstated_snapshot_fields_intact() {
    let snapshot = snapshot();
    let facts = RegistryModelFacts {
        max_output_tokens: Some(0),
        ..Default::default()
    };

    let result = get_model_capabilities(GetModelCapabilitiesInput {
        provider_id: "anthropic",
        model_id: "claude-opus-4-7",
        bundled_snapshot: Some(&snapshot),
        registry_model: Some(&facts),
        ..Default::default()
    });

    assert_eq!(result.context_window, Some(1_000_000));
    assert_eq!(result.max_output_tokens, Some(0));
    assert_eq!(result.reasoning, Some(true));
    assert_eq!(
        result.diagnostics.context_window,
        CapabilitySource::BundledSnapshot
    );
    assert_eq!(
        result.diagnostics.max_output_tokens,
        CapabilitySource::Registry
    );
}
