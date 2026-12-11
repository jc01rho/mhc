use model_core::ModelCapabilitiesSnapshot;
use model_core::ModelCapabilitiesSnapshotEntry;
use model_core::RETIRED_GPT_MINI_DISPLAY_NAME;
use model_core::RETIRED_GPT_MINI_ID;
use model_core::SnapshotLimit;
use model_core::merge_model_capabilities_snapshots;
use model_core::refresh_model_capabilities_snapshot;

fn snapshot(generated_at: &str, models: &[(&str, Option<i64>)]) -> ModelCapabilitiesSnapshot {
    ModelCapabilitiesSnapshot {
        generated_at: generated_at.to_string(),
        source_url: "https://models.dev/api.json".to_string(),
        models: models
            .iter()
            .map(|(id, context)| {
                (
                    (*id).to_string(),
                    ModelCapabilitiesSnapshotEntry {
                        id: (*id).to_string(),
                        limit: context.map(|context| SnapshotLimit {
                            context: Some(context),
                            ..Default::default()
                        }),
                        ..Default::default()
                    },
                )
            })
            .collect(),
    }
}

#[test]
fn merge_keeps_local_entries_and_replaces_or_adds_fresh_entries() {
    let committed = snapshot(
        "old",
        &[
            ("hand-scoped-model", Some(400_000)),
            ("gpt-5.4", Some(1_000_000)),
            ("steady-model", None),
        ],
    );
    let upstream = snapshot(
        "new",
        &[
            ("gpt-5.4", Some(1_050_000)),
            ("steady-model", None),
            ("brand-new-model", None),
        ],
    );

    let result = merge_model_capabilities_snapshots(&committed, &upstream);

    assert_eq!(result.snapshot.generated_at, "new");
    assert_eq!(result.snapshot.source_url, upstream.source_url);
    assert_eq!(
        result.snapshot.models.get("hand-scoped-model"),
        committed.models.get("hand-scoped-model")
    );
    assert_eq!(
        result.snapshot.models.get("gpt-5.4"),
        upstream.models.get("gpt-5.4")
    );
    assert_eq!(
        result.snapshot.models.get("brand-new-model"),
        upstream.models.get("brand-new-model")
    );
    assert_eq!(result.changes.added, vec!["brand-new-model"]);
    assert_eq!(result.changes.changed, vec!["gpt-5.4"]);
    assert_eq!(
        result.changes.kept_without_upstream,
        vec!["hand-scoped-model"]
    );
}

#[test]
fn identical_entries_produce_no_changes_even_with_new_snapshot_metadata() {
    let committed = snapshot("old", &[("steady", Some(1))]);
    let upstream = snapshot("new", &[("steady", Some(1))]);

    let result = merge_model_capabilities_snapshots(&committed, &upstream);

    assert_eq!(result.snapshot.generated_at, "new");
    assert!(result.changes.added.is_empty());
    assert!(result.changes.changed.is_empty());
    assert!(result.changes.kept_without_upstream.is_empty());
}

#[test]
fn added_model_ids_follow_locale_order_with_case_and_punctuation() {
    let committed = snapshot("old", &[("existing", None)]);
    let upstream = snapshot(
        "new",
        &[
            ("openai/gpt.6-alpha", None),
            ("openai/gpt_6-alpha", None),
            ("openai/GPT-6-Alpha", None),
            ("openai/gpt-6-alpha", None),
            ("openai/gpt-6-Alpha", None),
            ("anthropic/Claude-opus-5.5", None),
            ("anthropic/claude-opus-5_5", None),
        ],
    );

    let result = merge_model_capabilities_snapshots(&committed, &upstream);

    let expected = [
        "anthropic/claude-opus-5_5",
        "anthropic/Claude-opus-5.5",
        "openai/gpt_6-alpha",
        "openai/gpt-6-alpha",
        "openai/gpt-6-Alpha",
        "openai/GPT-6-Alpha",
        "openai/gpt.6-alpha",
    ];
    assert_eq!(result.changes.added, crate::support::strings(&expected));
    assert_eq!(
        result
            .snapshot
            .models
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        std::iter::once("existing")
            .chain(expected)
            .collect::<Vec<_>>()
    );
}

#[test]
fn changed_and_kept_ids_use_default_string_order_not_locale_order() {
    let committed = snapshot(
        "old",
        &[
            ("openai/gpt_6-alpha", Some(1)),
            ("openai/gpt-6-alpha", Some(1)),
            ("openai/GPT-6-Alpha", Some(1)),
            ("keep_z", None),
            ("keep-A", None),
            ("keep.a", None),
        ],
    );
    let upstream = snapshot(
        "new",
        &[
            ("openai/gpt_6-alpha", Some(2)),
            ("openai/gpt-6-alpha", Some(2)),
            ("openai/GPT-6-Alpha", Some(2)),
        ],
    );

    let result = merge_model_capabilities_snapshots(&committed, &upstream);

    assert_eq!(
        result.changes.changed,
        crate::support::strings(&[
            "openai/GPT-6-Alpha",
            "openai/gpt-6-alpha",
            "openai/gpt_6-alpha",
        ])
    );
    assert_eq!(
        result.changes.kept_without_upstream,
        crate::support::strings(&["keep-A", "keep.a", "keep_z"])
    );
}

#[test]
fn object_prototype_names_are_merged_as_ordinary_model_ids() {
    let committed = snapshot("old", &[("constructor", Some(1))]);
    let upstream = snapshot("new", &[("toString", Some(2))]);

    let result = merge_model_capabilities_snapshots(&committed, &upstream);

    assert_eq!(
        result.snapshot.models.get("constructor"),
        committed.models.get("constructor")
    );
    assert_eq!(
        result.snapshot.models.get("toString"),
        upstream.models.get("toString")
    );
    assert_eq!(result.changes.added, vec!["toString"]);
    assert_eq!(result.changes.kept_without_upstream, vec!["constructor"]);
}

#[test]
fn refresh_drops_retired_gpt_mini_entries_from_upstream() {
    // given (#10283): models.dev still lists the retired GPT Mini model under several providers.
    let committed = snapshot("old", &[("gpt-5.4", Some(1))]);
    let mut upstream = snapshot(
        "new",
        &[
            ("gpt-5.4", Some(1)),
            (RETIRED_GPT_MINI_ID, None),
            ("brand-new-model", None),
        ],
    );
    upstream.models.insert(
        format!("azure/{RETIRED_GPT_MINI_ID}"),
        ModelCapabilitiesSnapshotEntry {
            id: format!("azure/{RETIRED_GPT_MINI_ID}"),
            family: Some("gpt-mini".into()),
            ..Default::default()
        },
    );
    upstream.models.insert(
        format!("openai/{RETIRED_GPT_MINI_ID}-fast"),
        ModelCapabilitiesSnapshotEntry {
            id: format!("openai/{RETIRED_GPT_MINI_ID}-fast"),
            family: Some("gpt-mini".into()),
            ..Default::default()
        },
    );

    // when
    let result = refresh_model_capabilities_snapshot(&committed, &upstream);

    // then: none of those entries enters the tracked catalog and the refresh names them.
    let serialized = serde_json::to_string(&result.snapshot).expect("serialize");
    assert!(
        !serialized.to_lowercase().contains(RETIRED_GPT_MINI_ID),
        "{serialized}"
    );
    assert_eq!(result.changes.added, vec!["brand-new-model".to_string()]);
    assert_eq!(
        result.retired,
        crate::support::strings(&[
            &format!("azure/{RETIRED_GPT_MINI_ID}"),
            RETIRED_GPT_MINI_ID,
            &format!("openai/{RETIRED_GPT_MINI_ID}-fast"),
        ])
    );
}

#[test]
fn refresh_drops_an_entry_whose_family_is_the_retired_display_name() {
    let empty = snapshot("old", &[]);
    let mut upstream = snapshot("new", &[]);
    upstream.models.insert(
        "vendor/renamed".into(),
        ModelCapabilitiesSnapshotEntry {
            id: "vendor/renamed".into(),
            family: Some(RETIRED_GPT_MINI_DISPLAY_NAME.into()),
            ..Default::default()
        },
    );

    let result = refresh_model_capabilities_snapshot(&empty, &upstream);

    assert!(!result.snapshot.models.contains_key("vendor/renamed"));
    assert_eq!(result.retired, vec!["vendor/renamed".to_string()]);
}

#[test]
fn refresh_drops_a_retired_entry_already_in_the_committed_snapshot() {
    // given: the committed catalog still carries the retired model, and upstream no longer lists it.
    let committed = snapshot(
        "old",
        &[("gpt-5.4", Some(1)), (RETIRED_GPT_MINI_ID, Some(2))],
    );
    let upstream = snapshot("new", &[("gpt-5.4", Some(1))]);

    // when
    let result = refresh_model_capabilities_snapshot(&committed, &upstream);

    // then: it leaves the catalog, is named as retired, and is not kept without an upstream entry.
    assert!(!result.snapshot.models.contains_key(RETIRED_GPT_MINI_ID));
    assert_eq!(result.retired, vec![RETIRED_GPT_MINI_ID.to_string()]);
    assert!(result.changes.kept_without_upstream.is_empty());
    assert_eq!(
        result
            .snapshot
            .models
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["gpt-5.4"]
    );
}
