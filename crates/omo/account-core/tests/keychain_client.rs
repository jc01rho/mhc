#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use account_core::keychain_helper::client::{
    HelperCall, HelperError, HelperLease, HelperReply, HelperVerb, LeaseError, LeaseFuture,
    call_helper,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::oneshot;

static HELPER_SCRIPTS: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The fixture helper is a Python script with an absolute interpreter path, because the child starts with a cleared
/// environment and so cannot resolve one from `PATH`. A runner without that interpreter skips the protocol tests
/// instead of failing them.
fn fixture_interpreter() -> Option<&'static str> {
    const INTERPRETER: &str = "/usr/bin/python3";
    std::path::Path::new(INTERPRETER)
        .is_file()
        .then_some(INTERPRETER)
}

fn request(verb: HelperVerb) -> HelperCall {
    HelperCall {
        verb,
        account: "account".to_owned(),
        value: None,
        store: None,
    }
}

fn helper_script(directory: &Path, interpreter: &str, body: &str, receipt: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let path = directory.join("helper");
    let receipt = serde_json::to_string(&receipt.to_string_lossy()).expect("encode receipt path");
    let source = format!(
        "#!{interpreter}\nimport json, os, socket, sys\n{body}\nsys.stdin.read()\ns = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\ns.connect({receipt})\ns.sendall(b'done')\nos._exit(0)\n"
    );
    std::fs::write(&path, source).expect("write helper");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
        .expect("make helper executable");
    path
}

async fn helper_exited(listener: UnixListener) {
    let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .expect("helper exit receipt timed out")
        .expect("accept receipt");
    let mut receipt = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut receipt))
        .await
        .expect("helper exit timed out")
        .expect("read receipt");
    assert_eq!(receipt, b"done");
}

struct TestLease {
    marker: PathBuf,
    events: Mutex<Vec<&'static str>>,
    fail_restore: bool,
}

impl HelperLease for TestLease {
    fn hand_over(&self, pid: u32) -> LeaseFuture<'_> {
        Box::pin(async move {
            std::fs::write(&self.marker, pid.to_string())
                .map_err(|error| Box::new(error) as LeaseError)?;
            self.events.lock().expect("events").push("hand_over");
            Ok(())
        })
    }

    fn restore(&self) -> LeaseFuture<'_> {
        Box::pin(async move {
            self.events.lock().expect("events").push("restore");
            if self.fail_restore {
                return Err(Box::new(std::io::Error::other("lost lease")) as LeaseError);
            }
            Ok(())
        })
    }
}

struct ProbeLease {
    stream: Mutex<Option<oneshot::Receiver<UnixStream>>>,
    restored: Mutex<Option<oneshot::Sender<(bool, UnixStream)>>>,
}

impl HelperLease for ProbeLease {
    fn hand_over(&self, _pid: u32) -> LeaseFuture<'_> {
        Box::pin(async { Ok(()) })
    }

    fn restore(&self) -> LeaseFuture<'_> {
        Box::pin(async move {
            let receiver = self
                .stream
                .lock()
                .expect("stream")
                .take()
                .expect("receiver");
            let mut stream = receiver
                .await
                .map_err(|error| Box::new(error) as LeaseError)?;
            stream
                .write_all(b"?")
                .await
                .map_err(|error| Box::new(error) as LeaseError)?;
            let mut response = [0_u8; 4];
            stream
                .read_exact(&mut response)
                .await
                .map_err(|error| Box::new(error) as LeaseError)?;
            let sender = self
                .restored
                .lock()
                .expect("restored")
                .take()
                .expect("sender");
            sender.send((response == *b"OPEN", stream)).map_err(|_| {
                Box::new(std::io::Error::other("restore observer dropped")) as LeaseError
            })?;
            Ok(())
        })
    }
}

#[test]
fn reply_schema_rejects_unknown_null_and_out_of_range_fields() {
    let legacy: HelperReply =
        serde_json::from_str(r#"{"owned":true,"present":{"staging":false,"old":true}}"#)
            .expect("legacy helper response");
    assert!(legacy.present.expect("present").old_slots.is_none());

    for invalid in [
        r#"{"owned":true,"extra":1}"#,
        r#"{"value":null}"#,
        r#"{"present":{"staging":false,"old":true,"oldSlots":null}}"#,
        r#"{"present":{"staging":false,"old":true,"oldSlots":[8]}}"#,
        r#"{"present":{"staging":false,"old":true,"extra":1}}"#,
        r#"{"slot":1.5}"#,
        r#"{"error":"unknown"}"#,
    ] {
        assert!(
            serde_json::from_str::<HelperReply>(invalid).is_err(),
            "accepted {invalid}"
        );
    }
    let decimal_slot: HelperReply =
        serde_json::from_str(r#"{"slot":1.0}"#).expect("integer-valued slot");
    assert_eq!(decimal_slot.slot.expect("slot").index(), 1);
}

#[test]
fn debug_output_redacts_helper_values_and_untrusted_reasons() {
    let mut call = request(HelperVerb::Write);
    call.value = Some("synthetic-request-secret".to_owned());
    let reply: HelperReply = serde_json::from_str(
        r#"{"value":"synthetic-reply-secret","reason":"synthetic-reason-secret"}"#,
    )
    .expect("helper response");
    let debug = format!("{call:?} {reply:?}");
    for secret in [
        "synthetic-request-secret",
        "synthetic-reply-secret",
        "synthetic-reason-secret",
    ] {
        assert!(!debug.contains(secret));
    }
    assert_eq!(reply.reason.as_deref(), Some("synthetic-reason-secret"));
    let failure = HelperError::Restore(Box::new(std::io::Error::other("synthetic-error-secret")));
    assert!(!format!("{failure:?} {failure}").contains("synthetic-error-secret"));
}

#[tokio::test]
async fn mutation_without_lease_is_refused_before_starting_a_child() {
    let result = call_helper(
        PathBuf::from("/path/that/does/not/exist"),
        request(HelperVerb::Promote),
        None,
    )
    .await;
    assert!(matches!(
        result,
        Err(HelperError::LeaseRequired(HelperVerb::Promote))
    ));
}

#[tokio::test]
async fn read_exchanges_json_with_a_detached_child_and_closes_stdin() {
    let _serial = HELPER_SCRIPTS.lock().await;
    let Some(interpreter) = fixture_interpreter() else {
        eprintln!("skipping: fixture interpreter missing");
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let receipt = directory.path().join("receipt.sock");
    let listener = UnixListener::bind(&receipt).expect("receipt listener");
    let helper = helper_script(
        directory.path(),
        interpreter,
        "request = json.loads(sys.stdin.readline())\nok = request == {'v': 1, 'verb': 'read', 'account': 'account'} and os.getsid(0) == os.getpid()\nprint(json.dumps({'ok': ok}), flush=True)",
        &receipt,
    );

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        call_helper(helper, request(HelperVerb::Read), None),
    )
    .await
    .expect("helper call timed out")
    .expect("helper reply");
    assert_eq!(result.ok, Some(true));
    helper_exited(listener).await;
}

#[tokio::test]
async fn mutation_hands_the_lock_to_the_child_before_sending_and_restores_it() {
    let _serial = HELPER_SCRIPTS.lock().await;
    let Some(interpreter) = fixture_interpreter() else {
        eprintln!("skipping: fixture interpreter missing");
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let receipt = directory.path().join("receipt.sock");
    let marker = directory.path().join("lease");
    let listener = UnixListener::bind(&receipt).expect("receipt listener");
    let marker_json = serde_json::to_string(&marker.to_string_lossy()).expect("encode marker path");
    let body = format!(
        "request = json.loads(sys.stdin.readline())\nwith open({marker_json}, 'r') as marker:\n    owner = int(marker.read())\nok = owner == os.getpid() and request == {{'v': 1, 'verb': 'write', 'account': 'account', 'value': 'secret'}}\nprint(json.dumps({{'ok': ok}}), flush=True)"
    );
    let helper = helper_script(directory.path(), interpreter, &body, &receipt);
    let lease = Arc::new(TestLease {
        marker,
        events: Mutex::new(Vec::new()),
        fail_restore: false,
    });
    let lease_arg: Arc<dyn HelperLease> = lease.clone();
    let mut call = request(HelperVerb::Write);
    call.value = Some("secret".to_owned());

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        call_helper(helper, call, Some(lease_arg)),
    )
    .await
    .expect("helper call timed out")
    .expect("helper reply");
    assert_eq!(result.ok, Some(true));
    assert_eq!(
        *lease.events.lock().expect("events"),
        ["hand_over", "restore"]
    );
    helper_exited(listener).await;
}

#[tokio::test]
async fn failed_restoration_reaches_the_caller_after_a_reply() {
    let _serial = HELPER_SCRIPTS.lock().await;
    let Some(interpreter) = fixture_interpreter() else {
        eprintln!("skipping: fixture interpreter missing");
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let receipt = directory.path().join("receipt.sock");
    let listener = UnixListener::bind(&receipt).expect("receipt listener");
    let helper = helper_script(
        directory.path(),
        interpreter,
        "sys.stdin.readline()\nprint('{\"ok\":true}', flush=True)",
        &receipt,
    );
    let lease: Arc<dyn HelperLease> = Arc::new(TestLease {
        marker: directory.path().join("lease"),
        events: Mutex::new(Vec::new()),
        fail_restore: true,
    });

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        call_helper(helper, request(HelperVerb::Retire), Some(lease)),
    )
    .await
    .expect("helper call timed out");
    assert!(matches!(result, Err(HelperError::Restore(_))));
    helper_exited(listener).await;
}

#[tokio::test]
async fn invalid_json_is_reported_without_exposing_the_reply() {
    let _serial = HELPER_SCRIPTS.lock().await;
    let Some(interpreter) = fixture_interpreter() else {
        eprintln!("skipping: fixture interpreter missing");
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let receipt = directory.path().join("receipt.sock");
    let listener = UnixListener::bind(&receipt).expect("receipt listener");
    let helper = helper_script(
        directory.path(),
        interpreter,
        "sys.stdin.readline()\nprint('not json: secret', flush=True)",
        &receipt,
    );

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        call_helper(helper, request(HelperVerb::Read), None),
    )
    .await
    .expect("helper call timed out");
    assert!(matches!(result, Err(HelperError::InvalidJson)));
    helper_exited(listener).await;
}

#[tokio::test]
async fn an_oversized_reply_is_refused_instead_of_read_whole() {
    let _serial = HELPER_SCRIPTS.lock().await;
    let Some(interpreter) = fixture_interpreter() else {
        eprintln!("skipping: fixture interpreter missing");
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let receipt = directory.path().join("receipt.sock");
    let listener = UnixListener::bind(&receipt).expect("receipt listener");
    let helper = helper_script(
        directory.path(),
        interpreter,
        "try:\n    sys.stdin.readline()\n    print('{\"reason\":\"' + 'x' * 70000 + '\"}', flush=True)\nexcept Exception:\n    pass",
        &receipt,
    );

    let result = tokio::time::timeout(
        Duration::from_secs(5),
        call_helper(helper, request(HelperVerb::Read), None),
    )
    .await
    .expect("helper call timed out");
    assert!(matches!(result, Err(HelperError::UnexpectedReply)));
    helper_exited(listener).await;
}

#[tokio::test]
async fn missing_reply_restores_the_lease_and_preserves_both_failures() {
    let _serial = HELPER_SCRIPTS.lock().await;
    let Some(interpreter) = fixture_interpreter() else {
        eprintln!("skipping: fixture interpreter missing");
        return;
    };
    for fail_restore in [false, true] {
        let directory = tempfile::tempdir().expect("temporary directory");
        let receipt = directory.path().join("receipt.sock");
        let listener = UnixListener::bind(&receipt).expect("receipt listener");
        let receipt_json =
            serde_json::to_string(&receipt.to_string_lossy()).expect("encode receipt path");
        let body = format!(
            "sys.stdin.readline()\ns = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\ns.connect({receipt_json})\ns.sendall(b'done')\nos._exit(0)"
        );
        let helper = helper_script(directory.path(), interpreter, &body, &receipt);
        let lease = Arc::new(TestLease {
            marker: directory.path().join("lease"),
            events: Mutex::new(Vec::new()),
            fail_restore,
        });
        let lease_arg: Arc<dyn HelperLease> = lease.clone();

        let result = tokio::time::timeout(
            Duration::from_secs(5),
            call_helper(helper, request(HelperVerb::Stage), Some(lease_arg)),
        )
        .await
        .expect("helper call timed out");
        if fail_restore {
            assert!(matches!(
                result,
                Err(HelperError::CallAndRestore { call, .. }) if matches!(*call, HelperError::NoReply)
            ));
        } else {
            assert!(matches!(result, Err(HelperError::NoReply)));
        }
        assert_eq!(
            *lease.events.lock().expect("events"),
            ["hand_over", "restore"]
        );
        helper_exited(listener).await;
    }
}

#[tokio::test]
async fn cancelled_waiter_keeps_the_helper_alive_and_restores_before_eof() {
    let _serial = HELPER_SCRIPTS.lock().await;
    let Some(interpreter) = fixture_interpreter() else {
        eprintln!("skipping: fixture interpreter missing");
        return;
    };
    let directory = tempfile::tempdir().expect("temporary directory");
    let control = directory.path().join("control.sock");
    let listener = UnixListener::bind(&control).expect("control listener");
    let control_json =
        serde_json::to_string(&control.to_string_lossy()).expect("encode control path");
    let body = format!(
        "import select\ns = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)\ns.connect({control_json})\njson.loads(sys.stdin.readline())\ns.sendall(b'R')\nassert s.recv(1) == b'G'\nprint('{{\"ok\":true}}', flush=True)\nassert s.recv(1) == b'?'\nready, _, _ = select.select([sys.stdin.buffer], [], [], 0)\ns.sendall(b'EOF!' if ready else b'OPEN')\nsys.stdin.read()\ns.sendall(b'done')\nos._exit(0)"
    );
    let helper = helper_script(directory.path(), interpreter, &body, &control);
    let (stream_tx, stream_rx) = oneshot::channel();
    let (restored_tx, restored_rx) = oneshot::channel();
    let lease: Arc<dyn HelperLease> = Arc::new(ProbeLease {
        stream: Mutex::new(Some(stream_rx)),
        restored: Mutex::new(Some(restored_tx)),
    });
    let waiter = tokio::spawn(call_helper(
        helper,
        request(HelperVerb::Promote),
        Some(lease),
    ));
    let (mut stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept())
        .await
        .expect("helper did not connect")
        .expect("accept helper");
    let mut started = [0_u8; 1];
    tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut started))
        .await
        .expect("helper did not receive request")
        .expect("read request signal");
    assert_eq!(&started, b"R");
    waiter.abort();
    assert!(
        waiter
            .await
            .expect_err("waiter should be cancelled")
            .is_cancelled()
    );
    stream.write_all(b"G").await.expect("release reply");
    stream_tx.send(stream).expect("restore receiver");

    let (stdin_open, mut stream) = tokio::time::timeout(Duration::from_secs(5), restored_rx)
        .await
        .expect("lock was not restored")
        .expect("restore sender");
    assert!(stdin_open, "stdin closed before the lock was restored");
    let mut receipt = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut receipt))
        .await
        .expect("helper did not exit")
        .expect("read exit receipt");
    assert_eq!(receipt, b"done");
}
