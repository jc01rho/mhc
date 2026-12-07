//! Fake PipeWire driver tests: every test re-executes the test binary as a
//! child process with a stub `libpipewire-0.3.so.0` (built from
//! `testdata/fake_pipewire.c`) on `LD_LIBRARY_PATH`, then drives the real
//! `grab_frame` against it. The parent asserts the child exited successfully
//! and that the fake's log equals `SCXL`; the child asserts the mode-specific
//! outcome. The fake models PipeWire 1.4.2's quit semantics and logs `H` when a
//! stop would be lost and the real loop would hang, or `D` when loop entry and
//! exit do not pair up, so either regression changes the log. The child is
//! always reaped by GNU `timeout`, so no test can wait unboundedly.

use std::env;
use std::fs;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};

use super::super::lib::pipewire;
use super::grab_frame;

/// Marker that tells a re-executed test binary it is the child side.
const MARKER: &str = "SENPI_PIPEWIRE_STREAM_FAKE_CHILD";

/// Bounded deadline for the re-executed child (GNU timeout).
const TIMEOUT: &str = "15s";

/// The fake's log for a capture with no lost stop, balanced loop entry, and
/// teardown in order: stream, core, context, loop.
const TEARDOWN_LOG: &str = "SCXL";

/// Expected RGBA pixel for the frame/sync cases.
const EXPECTED_PIXEL: [u8; 4] = [0x33, 0x22, 0x11, 0xff];

fn run_case(mode: &str, test_name: &str) {
    if env::var_os(MARKER).is_some() {
        run_child(mode);
        return;
    }
    run_parent(mode, test_name);
}

/// Parent role: build the stub library, re-exec this binary as a child under
/// `timeout`, then assert the child exited successfully and the fake's
/// teardown log equals `SCXL`.
fn run_parent(mode: &str, test_name: &str) {
    let source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("src/capture/pipewire/testdata/fake_pipewire.c");
    let tempdir = tempfile::tempdir().expect("create tempdir for fake pipewire");
    let lib_out = tempdir.path().join("libpipewire-0.3.so.0");
    let log_out = tempdir.path().join(format!("pipewire_fake_{mode}.log"));

    let build = Command::new("timeout")
        .args([TIMEOUT, "cc", "-shared", "-fPIC", "-pthread", "-o"])
        .arg(lib_out)
        .arg(&source)
        .output()
        .expect("run cc to build fake_pipewire.c");
    assert!(
        build.status.success(),
        "cc failed to build {}: {}",
        source.display(),
        String::from_utf8_lossy(&build.stderr)
    );

    let test_name = test_name
        .split_once("::")
        .map_or(test_name, |(_, name)| name);
    let inherited = env::var_os("LD_LIBRARY_PATH");
    let library_path = env::join_paths(
        std::iter::once(tempdir.path().to_path_buf())
            .chain(inherited.iter().flat_map(env::split_paths)),
    )
    .expect("join LD_LIBRARY_PATH for the fake pipewire child");
    let child = Command::new("timeout")
        .arg(TIMEOUT)
        .arg(env::current_exe().expect("locate test binary"))
        .args(["--exact", test_name, "--nocapture"])
        .env("LD_LIBRARY_PATH", library_path)
        .env("PW_FAKE_MODE", mode)
        .env("PW_FAKE_LOG", &log_out)
        .env(MARKER, "1")
        .env_remove("SENPI_WAYLAND_TEST_DISABLE_PIPEWIRE")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn fake pipewire child");

    let output = child
        .wait_with_output()
        .expect("wait for fake pipewire child");

    assert!(
        output.status.success(),
        "child {test_name} (mode {mode}) did not succeed under the {TIMEOUT} deadline; \
         status: {}, stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("test result: ok. 1 passed;"),
        "child did not execute exactly one test: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    let log = fs::read_to_string(&log_out)
        .unwrap_or_else(|error| panic!("read pipewire fake teardown log for mode {mode}: {error}"));
    assert_eq!(
        log, TEARDOWN_LOG,
        "pipewire fake log for mode {mode} must equal SCXL (H: a stop was lost and the real loop would hang; D: loop enter/leave did not pair)"
    );
}

/// Child role: call the real `grab_frame` against the stub library and assert
/// the mode-specific outcome.
fn run_child(mode: &str) {
    let pipewire = pipewire().unwrap_or_else(|reason| {
        panic!("load stub libpipewire-0.3.so.0 via lib::pipewire: {reason}")
    });
    let (stream, _peer) = UnixStream::pair().expect("create UnixStream pair for portal remote");
    let fd = OwnedFd::from(stream);
    let result = grab_frame(pipewire, 1, fd);

    match mode {
        "frame" | "sync" => {
            let image = result.unwrap_or_else(|error| {
                panic!("grab_frame in {mode} mode should produce a frame, got error: {error}")
            });
            assert_eq!(
                (image.width(), image.height()),
                (1, 1),
                "frame size in {mode} mode"
            );
            assert_eq!(
                image.get_pixel(0, 0).0,
                EXPECTED_PIXEL,
                "frame pixel in {mode} mode"
            );
        }
        "silent" | "race" => {
            let error =
                result.expect_err("grab_frame without a frame should return a timeout error");
            assert!(
                error.contains("timeout"),
                "{mode} mode should return a timeout error, got: {error}"
            );
        }
        other => panic!("unknown PW_FAKE_MODE {other:?}"),
    }
}

#[test]
fn stream_fake_frame_returns_the_rgba_frame() {
    run_case(
        "frame",
        concat!(module_path!(), "::stream_fake_frame_returns_the_rgba_frame"),
    );
}

#[test]
fn stream_fake_sync_returns_the_rgba_frame() {
    run_case(
        "sync",
        concat!(module_path!(), "::stream_fake_sync_returns_the_rgba_frame"),
    );
}

#[test]
fn stream_fake_silent_returns_timeout_error() {
    run_case(
        "silent",
        concat!(module_path!(), "::stream_fake_silent_returns_timeout_error"),
    );
}

#[test]
fn stream_fake_deadline_before_loop_start_still_stops_the_loop() {
    run_case(
        "race",
        concat!(
            module_path!(),
            "::stream_fake_deadline_before_loop_start_still_stops_the_loop"
        ),
    );
}
