use account_core::listed_device::{ListedDevice, live_devices};
use account_core::live_device::LiveDevice;

#[test]
fn sync_principal_keeps_missing_null_and_value_apart() {
    let parse = |extra: &str| -> ListedDevice {
        serde_json::from_str(&format!(
            r#"{{"id":"d","name":"n","revokedAt":null{extra}}}"#
        ))
        .expect("listed row")
    };
    assert_eq!(parse("").sync_principal, None);
    assert_eq!(parse(r#","syncPrincipal":null"#).sync_principal, Some(None));
    assert_eq!(
        parse(r#","syncPrincipal":"p1""#).sync_principal,
        Some(Some("p1".to_string()))
    );
    let live: LiveDevice =
        serde_json::from_str(r#"{"id":"d","name":"n","current":false,"syncPrincipal":null}"#)
            .expect("live device");
    assert_eq!(live.sync_principal, Some(None));
    let round = serde_json::to_value(&live).expect("serialize");
    assert_eq!(round["syncPrincipal"], serde_json::Value::Null);
    assert!(
        serde_json::to_value(parse("").to_live())
            .expect("serialize")
            .get("syncPrincipal")
            .is_none()
    );
}

fn row(revoked_at: Option<String>) -> ListedDevice {
    ListedDevice {
        id: "dev-1".to_string(),
        name: "build-box".to_string(),
        kind: Some("cli".to_string()),
        platform: Some("linux".to_string()),
        created_at: Some("2026-12-01T00:00:00Z".to_string()),
        last_seen_at: None,
        current: Some(true),
        revoked_at,
        machine_bound: Some(true),
        syncing: Some(false),
        sync_principal: Some(Some("sync-principal-1".to_string())),
    }
}

#[test]
fn live_devices_drops_revoked_rows_and_maps_fields() {
    let listed = vec![row(None), row(Some("2026-12-02T00:00:00Z".to_string()))];
    let live = live_devices(listed);
    assert_eq!(live.len(), 1);
    let d = &live[0];
    assert_eq!(d.id, "dev-1");
    assert_eq!(d.name, "build-box");
    assert_eq!(d.kind.as_deref(), Some("cli"));
    assert_eq!(d.last_seen_at, None);
    assert!(d.current);
    assert_eq!(d.machine_bound, Some(true));
    assert_eq!(d.syncing, Some(false));
    assert_eq!(d.sync_principal, Some(Some("sync-principal-1".to_string())));
}

#[test]
fn listed_device_validation() {
    assert!(row(None).validate().is_ok());
    let mut bad = row(None);
    bad.id = String::new();
    assert!(bad.validate().is_err());
    let mut bad_principal = row(None);
    bad_principal.sync_principal = Some(Some(String::new()));
    assert!(bad_principal.validate().is_err());
}

#[test]
fn current_defaults_to_false() {
    let mut r = row(None);
    r.current = None;
    assert!(!r.to_live().current);
}

#[test]
fn a_listed_row_without_revoked_at_fails_the_parse_like_zod() {
    let missing: Result<ListedDevice, _> = serde_json::from_str(r#"{"id":"d","name":"n"}"#);
    assert!(missing.is_err());
    let null: ListedDevice =
        serde_json::from_str(r#"{"id":"d","name":"n","revokedAt":null}"#).expect("null revokedAt");
    assert_eq!(null.revoked_at, None);
}
