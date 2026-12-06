use account_core::machine_digest::{
    MACHINE_IDENTITY_CAPABILITY, advertises_machine_identity, machine_digest_of,
};

#[test]
fn machine_digest_is_sha256_of_the_prefixed_id() {
    // SHA256("omo-machine-v1" + "abc"), computed independently.
    let expected = {
        use sha2::{Digest, Sha256};
        let d = Sha256::digest(b"omo-machine-v1abc");
        d.iter().map(|b| format!("{b:02x}")).collect::<String>()
    };
    assert_eq!(machine_digest_of("abc"), expected);
    assert_eq!(machine_digest_of("abc").len(), 64);
    assert_ne!(machine_digest_of("abc"), machine_digest_of("abd"));
}

#[test]
fn advertises_machine_identity_reads_the_health_capability() {
    let health = serde_json::json!({
        "capabilities": { "machineIdentity": "hardware-digest-v1" }
    });
    assert!(advertises_machine_identity(&health));
    assert_eq!(MACHINE_IDENTITY_CAPABILITY, "hardware-digest-v1");
    let other = serde_json::json!({ "capabilities": { "machineIdentity": "other-v9" } });
    assert!(!advertises_machine_identity(&other));
    assert!(!advertises_machine_identity(&serde_json::json!({})));
    assert!(!advertises_machine_identity(
        &serde_json::json!({ "capabilities": 3 })
    ));
    assert!(!advertises_machine_identity(&serde_json::Value::Null));
}
