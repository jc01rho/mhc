use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use account_core::calls::custody_lock::LockWait;
use account_core::calls::custody_log::{
    AuditFailure, CustodyCapability, CustodyLog, CustodyLogBuilder, CustodyOutcome,
    CustodyPrincipal, PrincipalKind, audited, custody_log_path,
};
use account_core::calls::custody_owner_only::{
    CustodyOwnerOnly, OWNER_ONLY_MARKER, OWNER_ONLY_MARKER_MAX_AGE_MS, OwnerOnlyEntry,
    OwnerOnlyError, OwnerOnlyKind, OwnerOnlyPass, OwnerOnlyVerified, UnprotectedWarning,
    once_per_directory_to,
};
use account_core::calls::outcome::{CallOutcome, Refusal};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Eq)]
struct TestRefusal(&'static str);

impl Refusal for TestRefusal {
    fn code(&self) -> &str {
        self.0
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Boom(&'static str);

impl AuditFailure for Boom {
    fn code(&self) -> &'static str {
        self.0
    }
}

struct Fixture {
    _directory: tempfile::TempDir,
    home: String,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("temp dir");
        let home = directory.path().to_string_lossy().into_owned();
        Self {
            _directory: directory,
            home,
        }
    }

    fn path(&self) -> PathBuf {
        custody_log_path(&self.home)
    }

    fn lines(&self) -> Vec<String> {
        std::fs::read_to_string(self.path())
            .unwrap_or_default()
            .split('\n')
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    }

    fn records(&self) -> Vec<Value> {
        self.lines()
            .iter()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }

    fn log(&self, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> CustodyLog {
        CustodyLogBuilder::new(self.home.clone(), person())
            .now(now)
            .wait(LockWait {
                patience_ms: 200,
                cap_ms: 2_000,
            })
            .build()
    }

    fn seed(&self, lines: &[String]) {
        let path = self.path();
        std::fs::create_dir_all(path.parent().expect("parent")).expect("dir");
        std::fs::write(&path, lines.join("")).expect("seed");
    }
}

fn person() -> CustodyPrincipal {
    CustodyPrincipal {
        kind: PrincipalKind::Person,
        id: "501".to_owned(),
    }
}

fn session() -> CustodyPrincipal {
    CustodyPrincipal {
        kind: PrincipalKind::Session,
        id: "01-session".to_owned(),
    }
}

fn now_at(millis: i64) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    Arc::new(move || millis)
}

fn keys(record: &Value) -> Vec<String> {
    let mut keys: Vec<String> = record
        .as_object()
        .expect("object")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

const STARTED: [&str; 10] = [
    "at",
    "capability",
    "destination",
    "id",
    "operation_id",
    "phase",
    "pid",
    "principal",
    "starter_scope",
    "starter_start",
];

const TERMINAL: [&str; 8] = [
    "at",
    "capability",
    "destination",
    "id",
    "operation_id",
    "outcome",
    "phase",
    "principal",
];

fn with_code() -> Vec<String> {
    let mut keys: Vec<String> = TERMINAL.iter().map(|key| (*key).to_owned()).collect();
    keys.push("code".to_owned());
    keys.sort();
    keys
}

#[test]
fn a_successful_call_records_started_before_it_runs_and_a_terminal_ok_after() {
    let fixture = Fixture::new();
    let log = fixture.log(now_at(1_700_000_000_000));
    let mut seen = Vec::new();
    let answer = audited(
        Some(&log),
        CustodyCapability::Forget,
        || {
            seen = fixture
                .records()
                .iter()
                .map(|record| record["phase"].clone())
                .collect();
            Ok::<_, Boom>(CallOutcome::<_, TestRefusal>::ok(
                json!({"forgotten": true}),
            ))
        },
        None,
    )
    .expect("no failure");
    assert_eq!(seen, vec![json!("started")]);
    let records = fixture.records();
    assert_eq!(records.len(), 2);
    let started = &records[0];
    let terminal = &records[1];
    assert_eq!(started["capability"], json!("account.forget"));
    assert_eq!(started["principal"], json!({"kind": "person", "id": "501"}));
    assert_eq!(started["pid"], json!(std::process::id()));
    assert_eq!(terminal["outcome"], json!("ok"));
    assert_eq!(terminal["operation_id"], started["operation_id"]);
    assert_eq!(
        keys(started),
        STARTED
            .iter()
            .copied()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        keys(terminal),
        TERMINAL
            .iter()
            .copied()
            .map(str::to_owned)
            .collect::<Vec<_>>()
    );
    assert_eq!(
        answer,
        CallOutcome::Ok(account_core::calls::custody_log::Audited {
            value: json!({"forgotten": true}),
            audit_unavailable: false,
        })
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(fixture.path())
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn a_refusal_a_cancellation_and_a_failure_each_carry_a_closed_code() {
    let fixture = Fixture::new();
    let log = fixture.log(now_at(1_700_000_000_000));
    let refused = |code| CallOutcome::<Value, TestRefusal>::Refused(TestRefusal(code));
    audited(
        Some(&log),
        CustodyCapability::Forget,
        || Ok::<_, Boom>(refused("other_device")),
        None,
    )
    .expect("no failure");
    audited(
        Some(&log),
        CustodyCapability::SignIn,
        || Ok::<_, Boom>(refused("cancelled")),
        None,
    )
    .expect("no failure");
    let failure = audited(
        Some(&log),
        CustodyCapability::SignOut,
        || Err::<CallOutcome<Value, TestRefusal>, _>(Boom("internal_error")),
        None,
    );
    assert_eq!(failure, Err(Boom("internal_error")));
    let terminals: Vec<Value> = fixture
        .records()
        .into_iter()
        .filter(|record| record["phase"] == json!("terminal"))
        .collect();
    let summary: Vec<(String, String, Option<String>)> = terminals
        .iter()
        .map(|record| {
            (
                record["capability"].as_str().unwrap_or_default().to_owned(),
                record["outcome"].as_str().unwrap_or_default().to_owned(),
                record["code"].as_str().map(str::to_owned),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "account.forget".to_owned(),
                "refused".to_owned(),
                Some("other_device".to_owned())
            ),
            (
                "account.signIn".to_owned(),
                "cancelled".to_owned(),
                Some("cancelled".to_owned())
            ),
            (
                "account.signOut".to_owned(),
                "failed".to_owned(),
                Some("internal_error".to_owned())
            ),
        ]
    );
    for record in &terminals {
        assert_eq!(keys(record), with_code());
    }
}

#[test]
fn a_value_the_call_classes_as_partial_reads_partial_with_its_code() {
    let fixture = Fixture::new();
    let log = fixture.log(now_at(1_700_000_000_000));
    let read = |value: &Value| match value["revoked"].as_bool() {
        Some(true) => (CustodyOutcome::Ok, None),
        _ => (
            CustodyOutcome::Partial,
            Some("revoke_unconfirmed".to_owned()),
        ),
    };
    audited(
        Some(&log),
        CustodyCapability::SignOut,
        || {
            Ok::<_, Boom>(CallOutcome::<_, TestRefusal>::ok(
                json!({"signedOut": true, "revoked": false}),
            ))
        },
        Some(&read),
    )
    .expect("no failure");
    let terminal = fixture.records().pop().expect("terminal");
    assert_eq!(terminal["outcome"], json!("partial"));
    assert_eq!(terminal["code"], json!("revoke_unconfirmed"));
}

#[test]
fn a_log_that_cannot_be_written_leaves_the_call_running_and_says_so() {
    let fixture = Fixture::new();
    std::fs::create_dir_all(Path::new(&fixture.home).join(".omo")).expect("dir");
    std::fs::write(
        Path::new(&fixture.home).join(".omo").join("account-state"),
        "not a directory",
    )
    .expect("blocker");
    let log = fixture.log(now_at(1_700_000_000_000));
    let mut ran = false;
    let answer = audited(
        Some(&log),
        CustodyCapability::SignOut,
        || {
            ran = true;
            Ok::<_, Boom>(CallOutcome::<_, TestRefusal>::ok(
                json!({"signedOut": true, "revoked": true}),
            ))
        },
        None,
    )
    .expect("no failure");
    assert!(ran);
    assert_eq!(
        answer,
        CallOutcome::Ok(account_core::calls::custody_log::Audited {
            value: json!({"signedOut": true, "revoked": true}),
            audit_unavailable: true,
        })
    );
}

#[test]
fn an_operation_open_in_another_log_is_left_open_and_closes_itself() {
    let fixture = Fixture::new();
    let now = now_at(1_700_000_000_000);
    let first = fixture
        .log(Arc::clone(&now))
        .begin(CustodyCapability::Forget);
    let other = CustodyLogBuilder::new(
        fixture.home.clone(),
        CustodyPrincipal {
            kind: PrincipalKind::Script,
            id: "777".to_owned(),
        },
    )
    .now(Arc::clone(&now))
    .build();
    audited(
        Some(&other),
        CustodyCapability::SignOut,
        || {
            Ok::<_, Boom>(CallOutcome::<_, TestRefusal>::ok(
                json!({"signedOut": true}),
            ))
        },
        None,
    )
    .expect("no failure");
    first.end(CustodyOutcome::Ok, None).expect("terminal");
    let mine: Vec<(String, Option<String>)> = fixture
        .records()
        .into_iter()
        .filter(|record| record["capability"] == json!("account.forget"))
        .map(|record| {
            (
                record["phase"].as_str().unwrap_or_default().to_owned(),
                record["outcome"].as_str().map(str::to_owned),
            )
        })
        .collect();
    assert_eq!(
        mine,
        vec![
            ("started".to_owned(), None),
            ("terminal".to_owned(), Some("ok".to_owned())),
        ]
    );
}

fn started_line(
    operation: &str,
    at: &str,
    principal: &CustodyPrincipal,
    pid: Option<u32>,
) -> String {
    let mut value = json!({
        "id": format!("r-{operation}"),
        "at": at,
        "operation_id": operation,
        "principal": principal,
        "capability": "account.store.enable",
        "destination": "store",
        "phase": "started",
        "starter_start": null,
        "starter_scope": null,
    });
    if let Some(pid) = pid {
        value["pid"] = json!(pid);
    }
    format!("{value}\n")
}

fn terminal_line(operation: &str, at: &str, principal: &CustodyPrincipal) -> String {
    format!(
        "{}\n",
        json!({
            "id": format!("t-{operation}"),
            "at": at,
            "operation_id": operation,
            "principal": principal,
            "capability": "account.store.enable",
            "destination": "store",
            "phase": "terminal",
            "outcome": "ok",
        })
    )
}

#[test]
fn recovery_closes_a_dead_starter_as_interrupted_under_its_own_principal() {
    let fixture = Fixture::new();
    let now = 1_700_000_000_000;
    fixture.seed(&[started_line(
        "op-1",
        "2026-01-01T00:00:00.000Z",
        &session(),
        Some(2_147_483_647),
    )]);
    let log = fixture.log(now_at(now));
    assert!(log.refused(CustodyCapability::SignOut, "sender_not_allowed"));
    let closing = fixture
        .records()
        .into_iter()
        .find(|record| {
            record["operation_id"] == json!("op-1") && record["phase"] == json!("terminal")
        })
        .expect("closing record");
    assert_eq!(
        closing["principal"],
        json!({"kind": "session", "id": "01-session"})
    );
    assert_eq!(closing["capability"], json!("account.store.enable"));
    assert_eq!(closing["outcome"], json!("interrupted"));
    assert_eq!(closing["code"], json!("starter_ended"));
    assert_eq!(keys(&closing), with_code());
}

#[test]
fn a_boundary_refusal_is_one_terminal_record_with_its_code() {
    let fixture = Fixture::new();
    let log = fixture.log(now_at(1_700_000_000_000));
    assert!(log.refused(CustodyCapability::Forget, "sender_not_allowed"));
    let records = fixture.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["phase"], json!("terminal"));
    assert_eq!(records[0]["outcome"], json!("refused"));
    assert_eq!(records[0]["code"], json!("sender_not_allowed"));
    assert_eq!(keys(&records[0]), with_code());
}

#[test]
fn records_of_a_closed_operation_past_retention_are_pruned() {
    let fixture = Fixture::new();
    let old = "2026-01-01T00:00:00.000Z";
    let mut kept = started_line("op-expired", old, &session(), None);
    kept.push_str(&terminal_line("op-expired", old, &session()));
    let mut open = started_line("op-open", old, &session(), None);
    open.push_str(&started_line("op-closed", old, &session(), None));
    open.push_str(&terminal_line("op-closed", old, &session()));
    fixture.seed(&[kept, open]);
    let later = chrono::DateTime::parse_from_rfc3339(old)
        .expect("timestamp")
        .timestamp_millis()
        + 91 * 86_400_000;
    let log = fixture.log(now_at(later));
    assert!(log.refused(CustodyCapability::SignOut, "sender_not_allowed"));
    let remaining: Vec<String> = fixture
        .records()
        .into_iter()
        .map(|record| {
            format!(
                "{} {}",
                record["operation_id"].as_str().unwrap_or_default(),
                record["phase"].as_str().unwrap_or_default()
            )
        })
        .filter(|row| row.starts_with("op-"))
        .collect();
    assert_eq!(remaining, vec!["op-open started".to_owned()]);
}

#[test]
fn a_line_that_does_not_parse_is_kept_byte_for_byte() {
    let fixture = Fixture::new();
    let odd = [
        "null",
        "5",
        "\"text\"",
        "[]",
        "{}",
        "not json",
        "{ \"spaced\" :  true }",
    ];
    let mut lines: Vec<String> = odd.iter().map(|line| format!("{line}\n")).collect();
    lines.push(started_line(
        "op-dead",
        "2026-01-01T00:00:00.000Z",
        &session(),
        Some(2_147_483_647),
    ));
    fixture.seed(&lines);
    let log = fixture.log(now_at(1_700_000_000_000));
    assert!(log.refused(CustodyCapability::SignOut, "sender_not_allowed"));
    let kept = fixture.lines();
    assert_eq!(&kept[..odd.len()], &odd);
    let closed: Vec<String> = fixture
        .records()
        .into_iter()
        .filter(|record| record["operation_id"] == json!("op-dead"))
        .filter_map(|record| record["outcome"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(closed, vec!["interrupted".to_owned()]);
}

#[test]
fn no_record_holds_the_value_the_call_returned() {
    let fixture = Fixture::new();
    let log = fixture.log(now_at(1_700_000_000_000));
    audited(
        Some(&log),
        CustodyCapability::Forget,
        || {
            Ok::<_, Boom>(CallOutcome::<_, TestRefusal>::ok(
                json!({"forgotten": true, "secret": "custody-canary-value"}),
            ))
        },
        None,
    )
    .expect("no failure");
    let text = std::fs::read_to_string(fixture.path()).expect("log");
    assert!(!text.contains("custody-canary-value"));
}

struct Passes {
    seen: Mutex<Vec<Vec<OwnerOnlyKind>>>,
    fails: Mutex<bool>,
}

impl Passes {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            seen: Mutex::new(Vec::new()),
            fails: Mutex::new(false),
        })
    }

    fn pass(self: &Arc<Self>) -> OwnerOnlyPass {
        let this = Arc::clone(self);
        Arc::new(move |entries: &[OwnerOnlyEntry]| {
            this.seen
                .lock()
                .expect("passes")
                .push(entries.iter().map(|entry| entry.kind).collect());
            if *this.fails.lock().expect("fails") {
                return Err(OwnerOnlyError {
                    message: "canary-pass-failed".to_owned(),
                });
            }
            Ok(OwnerOnlyVerified {
                sid: "S-1-5-21-1-2-3-1001".to_owned(),
                account: "HOST\\person".to_owned(),
            })
        })
    }

    fn count(&self) -> usize {
        self.seen.lock().expect("passes").len()
    }
}

fn owner_only(passes: &Arc<Passes>, now: i64, account: &'static str) -> CustodyOwnerOnly {
    CustodyOwnerOnly::new(passes.pass(), now_at(now))
        .with_account(move || account.to_owned())
        .with_warning(Arc::new(|_| {}))
}

#[test]
fn the_protection_pass_runs_once_over_the_directory_and_the_new_log() {
    let fixture = Fixture::new();
    let passes = Passes::new();
    let directory = custody_log_path(&fixture.home)
        .parent()
        .expect("dir")
        .to_path_buf();
    std::fs::create_dir_all(&directory).expect("dir");
    let log = custody_log_path(&fixture.home);
    std::fs::write(&log, "").expect("log");
    owner_only(&passes, 1_700_000_000_000, "HOST\\person").ensure(&directory, Some(&log));
    owner_only(&passes, 1_700_000_000_000, "HOST\\person").ensure(&directory, Some(&log));
    assert_eq!(
        passes.seen.lock().expect("passes").clone(),
        vec![vec![OwnerOnlyKind::Dir, OwnerOnlyKind::File]]
    );
    assert!(directory.join(OWNER_ONLY_MARKER).exists());
}

#[test]
fn a_marker_for_another_account_a_recreated_directory_or_an_old_marker_runs_the_pass_again() {
    let fixture = Fixture::new();
    let passes = Passes::new();
    let directory = custody_log_path(&fixture.home)
        .parent()
        .expect("dir")
        .to_path_buf();
    std::fs::create_dir_all(&directory).expect("dir");
    let now = 1_700_000_000_000;
    owner_only(&passes, now, "HOST\\person").ensure(&directory, None);
    owner_only(&passes, now, "HOST\\someone-else").ensure(&directory, None);
    let marker = directory.join(OWNER_ONLY_MARKER);
    let text = std::fs::read_to_string(&marker).expect("marker");
    let mut value: Value = serde_json::from_str(&text).expect("marker json");
    value["dir"] = json!("0:0:0");
    std::fs::write(&marker, value.to_string()).expect("rewrite");
    owner_only(&passes, now, "HOST\\person").ensure(&directory, None);
    owner_only(
        &passes,
        now + OWNER_ONLY_MARKER_MAX_AGE_MS + 60_000,
        "HOST\\person",
    )
    .ensure(&directory, None);
    assert_eq!(passes.count(), 4);
}

#[cfg(unix)]
#[test]
fn a_marker_that_is_a_link_to_a_valid_one_counts_as_no_marker() {
    let fixture = Fixture::new();
    let passes = Passes::new();
    let directory = custody_log_path(&fixture.home)
        .parent()
        .expect("dir")
        .to_path_buf();
    std::fs::create_dir_all(&directory).expect("dir");
    owner_only(&passes, 1_700_000_000_000, "HOST\\person").ensure(&directory, None);
    let marker = directory.join(OWNER_ONLY_MARKER);
    let elsewhere = Path::new(&fixture.home).join("elsewhere-marker");
    std::fs::copy(&marker, &elsewhere).expect("copy");
    std::fs::remove_file(&marker).expect("remove");
    std::os::unix::fs::symlink(&elsewhere, &marker).expect("link");
    owner_only(&passes, 1_700_000_000_000, "HOST\\person").ensure(&directory, None);
    assert_eq!(passes.count(), 2);
}

#[cfg(unix)]
#[test]
fn a_protected_directory_that_is_a_link_to_a_valid_one_counts_as_no_marker() {
    let fixture = Fixture::new();
    let passes = Passes::new();
    let directory = custody_log_path(&fixture.home)
        .parent()
        .expect("dir")
        .to_path_buf();
    std::fs::create_dir_all(&directory).expect("dir");
    let now = 1_700_000_000_000;
    owner_only(&passes, now, "HOST\\person").ensure(&directory, None);
    let real = Path::new(&fixture.home)
        .join(".omo")
        .join("account-state-real");
    std::fs::rename(&directory, &real).expect("rename");
    std::os::unix::fs::symlink(&real, &directory).expect("link");
    owner_only(&passes, now, "HOST\\person").ensure(&directory, None);
    assert_eq!(passes.count(), 2);
}

#[test]
fn a_failing_pass_still_lets_the_record_be_written_and_is_recorded_once() {
    let fixture = Fixture::new();
    let passes = Passes::new();
    *passes.fails.lock().expect("fails") = true;
    for _ in 0..2 {
        let log = CustodyLogBuilder::new(fixture.home.clone(), person())
            .now(now_at(1_700_000_000_000))
            .owner_only(passes.pass())
            .build();
        assert!(log.refused(CustodyCapability::SignOut, "sender_not_allowed"));
    }
    assert_eq!(fixture.records().len(), 2);
    assert!(
        !custody_log_path(&fixture.home)
            .parent()
            .expect("dir")
            .join(OWNER_ONLY_MARKER)
            .exists()
    );
    assert_eq!(passes.count(), 1);
}

#[test]
fn no_verified_pass_still_writes_the_record_and_names_the_directory_once() {
    let fixture = Fixture::new();
    let messages: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink: UnprotectedWarning = once_per_directory_to(Arc::new({
        let messages = Arc::clone(&messages);
        move |line: &str| messages.lock().expect("messages").push(line.to_owned())
    }));
    for _ in 0..2 {
        let log = CustodyLogBuilder::new(fixture.home.clone(), person())
            .now(now_at(1_700_000_000_000))
            .verified_pass_required(true, Arc::clone(&sink))
            .build();
        assert!(log.refused(CustodyCapability::SignOut, "sender_not_allowed"));
    }
    assert_eq!(fixture.records().len(), 2);
    let directory = custody_log_path(&fixture.home)
        .parent()
        .expect("dir")
        .to_path_buf();
    assert!(!directory.join(OWNER_ONLY_MARKER).exists());
    let messages = messages.lock().expect("messages");
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains(&directory.display().to_string()),
        "{}",
        messages[0]
    );
}
