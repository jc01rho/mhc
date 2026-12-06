use omo_config_core::internal::validate::safe_parse;
use omo_config_core::{
    is_github_cli_reminder_enabled, omo_config_layer_schema, omo_config_profile_schema,
    omo_config_schema, omo_typed_harness_config_schema,
};
use serde_json::json;

#[test]
fn github_cli_reminder_is_enabled_unless_explicitly_disabled() {
    for (config, expected) in [
        (json!({}), true),
        (json!({ "github_cli_reminder": {} }), true),
        (json!({ "github_cli_reminder": { "enabled": true } }), true),
        (
            json!({ "github_cli_reminder": { "enabled": false } }),
            false,
        ),
    ] {
        assert_eq!(is_github_cli_reminder_enabled(&config), expected);
    }
}

#[test]
fn github_cli_reminder_is_validated_at_every_config_layer() {
    for schema in [
        omo_config_schema(),
        omo_config_layer_schema(),
        omo_config_profile_schema(),
        omo_typed_harness_config_schema(),
    ] {
        let value = json!({ "github_cli_reminder": { "enabled": false } });
        let parsed = safe_parse(&schema, &value).expect("valid reminder setting");
        assert_eq!(parsed["github_cli_reminder"]["enabled"], json!(false));
        assert!(
            safe_parse(
                &schema,
                &json!({ "github_cli_reminder": { "enabled": "false" } })
            )
            .is_err()
        );
        assert!(
            safe_parse(
                &schema,
                &json!({ "github_cli_reminder": { "unexpected": true } })
            )
            .is_err()
        );
    }
}
