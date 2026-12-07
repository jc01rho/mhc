use std::fs;
use std::path::Path;

use account_core::keychain_helper::{
    RUNTIME_CAPABILITIES_FILE, RUNTIME_CAPABILITIES_TEXT, runtime_declares_keychain_handoff,
};

fn runtime_beside(root: &Path, capabilities: &str) -> std::path::PathBuf {
    fs::write(root.join(RUNTIME_CAPABILITIES_FILE), capabilities).expect("capabilities file");
    root.join("omo")
}

#[test]
fn the_capability_file_name_and_bytes_are_the_cross_repo_contract() {
    assert_eq!(RUNTIME_CAPABILITIES_FILE, "omo-runtime-capabilities.json");
    assert_eq!(RUNTIME_CAPABILITIES_TEXT, "{\"keychainHandoff\":1}\n");
}

#[test]
fn a_runtime_declares_the_handoff_only_through_the_file_beside_it() {
    let root = tempfile::tempdir().expect("tempdir");
    let runtime = runtime_beside(root.path(), RUNTIME_CAPABILITIES_TEXT);

    assert!(runtime_declares_keychain_handoff(&runtime));
    assert!(!runtime_declares_keychain_handoff(
        &root.path().join("elsewhere").join("omo")
    ));
}

#[test]
fn a_capability_file_that_does_not_declare_level_one_or_above_is_refused() {
    let cases = [
        ("", false),
        ("not json", false),
        ("{}", false),
        ("{\"keychainHandoff\":0}", false),
        ("{\"keychainHandoff\":1.5}", false),
        ("{\"keychainHandoff\":\"1\"}", false),
        ("{\"keychainHandoff\":2}", true),
    ];
    for (text, expected) in cases {
        let root = tempfile::tempdir().expect("tempdir");
        let runtime = runtime_beside(root.path(), text);
        assert_eq!(
            runtime_declares_keychain_handoff(&runtime),
            expected,
            "capabilities {text:?}"
        );
    }
}

#[test]
fn a_runtime_with_no_capability_file_or_no_parent_is_false() {
    let root = tempfile::tempdir().expect("tempdir");
    assert!(!runtime_declares_keychain_handoff(&root.path().join("omo")));
}
