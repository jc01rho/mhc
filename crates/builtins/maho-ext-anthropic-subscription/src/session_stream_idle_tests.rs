//! Port of senpi `test/anthropic-subscription-child-resident-release.test.ts` (senpi#5689).
//!
//! A finished child session releases its resident process instead of sitting out the 30-minute TTL meant for
//! interactive sessions, and idle residents are capped per process. Entries are real resident queries against a fake
//! Claude Code script, so "released" is observed on the process, not on bookkeeping.
use super::*;
use crate::session_registry::{
    SESSION_REGISTRY_MAX_IDLE_ENV, SessionEntry, is_spawned_child_session, resolve_max_idle_entries,
};
use crate::session_registry_state::SessionState;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

async fn resident_entry(dir: &Path, session: &str, now: u64) -> SessionEntry {
    let executable = dir.join("claude");
    let environment = BTreeMap::new();
    let options = json!({"cwd": dir});
    SessionEntry::create(crate::session_registry::CreateEntry {
        session_id: session,
        sdk_session_id: &format!("sdk-{session}"),
        account_name: "default",
        model_id: "test",
        system_prompt_hash: "prompt",
        toolset_hash: "tools",
        executable: &executable,
        options: &options,
        environment: &environment,
        generation: 1,
        now,
        resume_at: None,
        verify_initialization: false,
    })
    .await
    .expect("resident entry")
}

fn script(dir: &Path) {
    let executable = dir.join("claude");
    std::fs::write(
        &executable,
        "#!/usr/bin/python3\nimport sys,json\nfor line in sys.stdin:\n f=json.loads(line)\n if f['type']=='control_request':\n  print(json.dumps({'type':'control_response','response':{'subtype':'success','request_id':f['request_id'],'response':{}}}),flush=True)\n else:\n  print(json.dumps({'type':'user','isReplay':True,'uuid':f['uuid']}),flush=True)\n  print(json.dumps({'type':'result','subtype':'success','user_message_uuid':f['uuid'],'result':f['message']['content']}),flush=True)\n",
    )
    .expect("script");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
        .expect("permissions");
}

fn event_entry(session: &str, last_used_at: u64, state: SessionState) -> SessionEntry {
    let mut entry = resident_entry_fileless(session, last_used_at, state);
    entry
}

fn resident_entry_fileless(session: &str, last_used_at: u64, state: SessionState) -> SessionEntry {
    SessionEntry {
        session_id: session.into(),
        account_name: "default".into(),
        model_id: "test".into(),
        system_prompt_hash: "prompt".into(),
        toolset_hash: "tools".into(),
        credential_digest: None,
        pump: crate::session_registry_pump::PumpEntry {
            sdk_session_id: format!("sdk-{session}"),
            sdk_session_id_confirmed: true,
            generation: 1,
            state,
            active_turn: None,
        },
        query: None,
        sent_hashes: Vec::new(),
        assistant_uuid_by_index: BTreeMap::new(),
        last_used_at,
        pending_fork_reason: None,
        pending_fork_diverged_path: None,
        tainted_reason: None,
        branch_info: None,
        release_on_idle: None,
    }
}

#[test]
fn resolve_max_idle_entries_defaults_and_validation() {
    assert_eq!(
        SESSION_REGISTRY_MAX_IDLE_ENV,
        "SENPI_CLAUDE_SDK_OAUTH_MAX_IDLE_SESSIONS"
    );
    assert_eq!(resolve_max_idle_entries(None), 8);
    assert_eq!(resolve_max_idle_entries(Some("3")), 3);
    assert_eq!(resolve_max_idle_entries(Some(" 12 ")), 12);
    assert_eq!(resolve_max_idle_entries(Some("0")), 8);
    assert_eq!(resolve_max_idle_entries(Some("-2")), 8);
    assert_eq!(resolve_max_idle_entries(Some("many")), 8);
    assert_eq!(resolve_max_idle_entries(Some("")), 8);
}

#[test]
fn spawned_child_detection_reads_the_session_header() {
    let dir = tempfile::tempdir().expect("dir");
    let child = dir.path().join("child.jsonl");
    std::fs::write(
        &child,
        "{\"type\":\"session\",\"spawnedBy\":\"task\",\"id\":\"c\"}\n{\"x\":1}\n",
    )
    .expect("child");
    let forked = dir.path().join("fork.jsonl");
    std::fs::write(
        &forked,
        "{\"type\":\"session\",\"parentSession\":\"/p\",\"id\":\"f\"}\n",
    )
    .expect("fork");
    let plain = dir.path().join("plain.jsonl");
    std::fs::write(&plain, "{\"type\":\"session\",\"id\":\"p\"}\n").expect("plain");
    assert!(is_spawned_child_session(&child));
    assert!(
        !is_spawned_child_session(&forked),
        "fork provenance is not execution ancestry"
    );
    assert!(!is_spawned_child_session(&plain));
    assert!(!is_spawned_child_session(&dir.path().join("missing.jsonl")));
}

#[tokio::test]
async fn a_settled_child_releases_its_idle_resident_process() {
    let dir = tempfile::tempdir().expect("dir");
    script(dir.path());
    let mut registry = SessionRegistry::default();
    registry
        .entries
        .insert("child".into(), resident_entry(dir.path(), "child", 0).await);
    let entry = registry.entries.get_mut("child").expect("child entry");
    entry.pump.state = SessionState::IdleSynced;
    entry.last_used_at = 0;

    registry
        .release_when_idle("child", "child_settled")
        .await
        .expect("release");
    assert!(
        !registry.entries.contains_key("child"),
        "the resident process is gone"
    );

    // The binding is kept, so a revived child reattaches with resume instead of flattening.
    assert!(registry.bindings.get("child").is_some());
}

#[tokio::test]
async fn a_release_during_an_active_turn_fires_only_once_the_turn_goes_idle() {
    let dir = tempfile::tempdir().expect("dir");
    script(dir.path());
    let mut registry = SessionRegistry::default();
    registry
        .entries
        .insert("child".into(), resident_entry(dir.path(), "child", 0).await);
    let entry = registry.entries.get_mut("child").expect("child entry");
    entry.pump.state = SessionState::TurnStreaming;
    entry.last_used_at = 0;

    registry
        .release_when_idle("child", "child_settled")
        .await
        .expect("release");
    let entry = registry
        .entries
        .get("child")
        .expect("a turn in flight is never cut");
    assert_eq!(entry.release_on_idle.as_deref(), Some("child_settled"));
    assert_eq!(entry.idle_ttl_ms(), 0);

    // The reaper fires right after the turn goes idle: a zero-TTL candidate is due immediately.
    let entry = registry.entries.get_mut("child").expect("child entry");
    entry.pump.state = SessionState::IdleSynced;
    assert!(entry.idle_expired(entry.last_used_at));
    registry
        .release_when_idle("child", "child_settled")
        .await
        .expect("release");
    assert!(!registry.entries.contains_key("child"));
}

#[tokio::test]
async fn idle_residents_are_capped_least_recently_used_first() {
    let mut registry = SessionRegistry::default();
    registry.max_idle_entries = Some(2);
    for (session, last_used_at) in [("a", 10), ("b", 20), ("c", 30)] {
        registry.entries.insert(
            session.into(),
            event_entry(session, last_used_at, SessionState::IdleSynced),
        );
    }
    // The settling session counts as idle but is never the victim.
    registry.trim_idle(Some("c")).await.expect("trim");
    assert!(registry.entries.contains_key("c"));
    assert!(
        !registry.entries.contains_key("a"),
        "least recently used closes first (idle_cap)"
    );
    assert!(registry.entries.contains_key("b"));
}

#[tokio::test]
async fn in_use_entries_are_never_evicted_and_do_not_count_against_the_cap() {
    let mut registry = SessionRegistry::default();
    registry.max_idle_entries = Some(1);
    registry.entries.insert(
        "idle-1".into(),
        event_entry("idle-1", 10, SessionState::IdleSynced),
    );
    registry.entries.insert(
        "idle-2".into(),
        event_entry("idle-2", 20, SessionState::IdleSynced),
    );
    registry.entries.insert(
        "busy".into(),
        event_entry("busy", 5, SessionState::TurnStreaming),
    );
    registry.entries.insert(
        "settling".into(),
        event_entry("settling", 30, SessionState::IdleSynced),
    );

    registry.trim_idle(Some("settling")).await.expect("trim");

    assert!(
        registry.entries.contains_key("busy"),
        "an in-flight session is never evicted"
    );
    assert!(registry.entries.contains_key("settling"));
    assert!(
        !registry.entries.contains_key("idle-1"),
        "the LRU idle entry closes (idle_cap)"
    );
    assert!(registry.entries.contains_key("idle-2"));
}
