use account_core::calls::process_scope::{
    NamedProcess, NamedScope, ProcessState, process_scope, process_start, process_state,
    process_state_with,
};
use serde_json::json;

#[test]
fn unreadable_reader_scope_never_marks_a_named_process_dead() {
    let scope = process_scope().unwrap_or_else(|| "unavailable-scope".to_owned());
    let named = NamedProcess {
        pid: std::process::id(),
        start: process_start(std::process::id()),
        scope: NamedScope::Known(scope),
    };
    assert_eq!(process_state(&named, None), ProcessState::Unknown);
}

#[test]
fn live_pid_requires_a_readable_matching_start_in_its_scope() {
    let scope = process_scope().unwrap_or_else(|| "unavailable-scope".to_owned());
    let named = NamedProcess {
        pid: std::process::id(),
        start: Some("boot:start".to_owned()),
        scope: NamedScope::Known(scope.clone()),
    };
    assert_eq!(
        process_state_with(&named, Some(&scope), |_| None),
        ProcessState::Unknown
    );
    assert_eq!(
        process_state_with(&named, Some(&scope), |_| Some("boot:start".into())),
        ProcessState::Alive
    );
    assert_eq!(
        process_state_with(&named, Some(&scope), |_| Some("boot:other".into())),
        ProcessState::Gone
    );
}

#[test]
fn absent_and_unreadable_scope_fields_remain_distinct() {
    let legacy = NamedProcess::from_fields(&json!({"pid": 1}), "start", "scope").expect("pid");
    let unknown = NamedProcess::from_fields(&json!({"pid": 1, "scope": null}), "start", "scope")
        .expect("pid");
    assert_eq!(legacy.scope, NamedScope::Absent);
    assert_eq!(unknown.scope, NamedScope::Unknown);
    assert!(NamedProcess::from_fields(&json!({"pid": 0}), "start", "scope").is_none());
    assert!(NamedProcess::from_fields(&json!({"pid": 1.0}), "start", "scope").is_some());
    assert!(NamedProcess::from_fields(&json!({"pid": 1.5}), "start", "scope").is_none());
}

#[test]
fn an_empty_identity_field_is_an_unreadable_identity_not_a_value_to_compare() {
    let blank = NamedProcess::from_fields(
        &json!({"pid": 1, "start": "", "scope": "  "}),
        "start",
        "scope",
    )
    .expect("pid");
    assert_eq!(blank.start, None);
    assert_eq!(blank.scope, NamedScope::Unknown);
}

#[test]
fn a_record_without_a_scope_field_is_judged_with_the_supplied_start_reader() {
    let named = NamedProcess {
        pid: std::process::id(),
        start: Some("boot:start".to_owned()),
        scope: NamedScope::Absent,
    };
    assert_eq!(
        process_state_with(&named, None, |_| Some("boot:start".into())),
        ProcessState::Alive
    );
    assert_eq!(
        process_state_with(&named, None, |_| Some("boot:other".into())),
        ProcessState::Gone
    );
}

#[cfg(target_os = "linux")]
#[test]
fn linux_uses_the_running_process_boot_and_namespace_identities() {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").expect("boot id");
    let namespace = std::fs::read_link("/proc/self/ns/pid").expect("pid namespace");
    let namespace = namespace.to_str().expect("namespace text");
    let inode = namespace
        .strip_prefix("pid:[")
        .and_then(|value| value.strip_suffix(']'))
        .expect("namespace inode");
    let scope = process_scope().expect("process scope");
    assert_eq!(scope, format!("{}:pid-ns:{inode}", boot.trim()));
    let start = process_start(std::process::id()).expect("process start");
    assert!(start.starts_with(&format!("{}:linux-proc-start-ticks:", boot.trim())));
    let named = NamedProcess {
        pid: std::process::id(),
        start: Some(start),
        scope: NamedScope::Known(scope.clone()),
    };
    assert_eq!(process_state(&named, Some(&scope)), ProcessState::Alive);
}
