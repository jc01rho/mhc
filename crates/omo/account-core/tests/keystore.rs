use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use account_core::keyring::keystore::{
    KeyStore, KeyStoreError, OsKeyStoreOptions, SecretApi, SecretApiError, SecretCommandResult,
    SecretCommandRunner, create_os_key_store,
};

const SENTINEL: &str = "SYNTHETIC-BACKEND-OUTPUT-7f3a";

type Scripted = io::Result<(i32, String, String)>;

struct Call {
    argv: Vec<String>,
    input: Option<String>,
}

#[derive(Default)]
struct FakeRunner {
    calls: Mutex<Vec<Call>>,
    results: Mutex<VecDeque<Scripted>>,
}

impl FakeRunner {
    fn answering(results: Vec<io::Result<(i32, &str, &str)>>) -> Arc<Self> {
        let runner = Self::default();
        *runner.results.lock().expect("results") = results
            .into_iter()
            .map(|r| r.map(|(code, out, err)| (code, out.to_owned(), err.to_owned())))
            .collect();
        Arc::new(runner)
    }

    fn call(&self, index: usize) -> (Vec<String>, Option<String>) {
        let calls = self.calls.lock().expect("calls");
        (calls[index].argv.clone(), calls[index].input.clone())
    }

    fn call_count(&self) -> usize {
        self.calls.lock().expect("calls").len()
    }
}

impl SecretCommandRunner for FakeRunner {
    fn run(&self, argv: &[String], input: Option<&str>) -> io::Result<SecretCommandResult> {
        self.calls.lock().expect("calls").push(Call {
            argv: argv.to_vec(),
            input: input.map(str::to_owned),
        });
        let next = self
            .results
            .lock()
            .expect("results")
            .pop_front()
            .expect("an unscripted command ran");
        next.map(|(code, stdout, stderr)| SecretCommandResult {
            code,
            stdout,
            stderr,
        })
    }
}

fn options(platform: &str, runner: &Arc<FakeRunner>) -> OsKeyStoreOptions {
    OsKeyStoreOptions {
        platform: platform.to_owned(),
        run: runner.clone(),
        secrets: None,
        local_app_data: Some(r"C:\Users\u\AppData\Local".to_owned()),
        home_dir: r"C:\Users\u".to_owned(),
    }
}

fn store(platform: &str, runner: &Arc<FakeRunner>) -> Box<dyn KeyStore> {
    create_os_key_store("device-keys-v1", options(platform, runner)).expect("supported platform")
}

fn spawn_failure() -> io::Result<(i32, &'static str, &'static str)> {
    Err(io::Error::other(SENTINEL))
}

fn error_text(result: Result<impl Sized, KeyStoreError>) -> String {
    match result {
        Ok(_) => panic!("expected the keystore to refuse"),
        Err(error) => error.to_string(),
    }
}

#[test]
fn macos_read_passes_the_account_on_argv_and_maps_exit_44_to_no_record() {
    let runner = FakeRunner::answering(vec![
        Ok((0, "secret-record\n", "")),
        Ok((44, "", "")),
        Ok((0, "", "")),
    ]);
    let keystore = store("darwin", &runner);
    assert_eq!(
        keystore.read().expect("read"),
        Some("secret-record".to_owned())
    );
    assert_eq!(keystore.read().expect("read"), None);
    assert_eq!(keystore.read().expect("read"), Some(String::new()));
    let (argv, input) = runner.call(0);
    assert_eq!(
        argv,
        [
            "security",
            "find-generic-password",
            "-s",
            "omo-cli",
            "-a",
            "omo-device-keys-device-keys-v1",
            "-w"
        ]
    );
    assert_eq!(input, None);
}

#[test]
fn macos_write_sends_the_whole_add_line_on_stdin_only() {
    let runner = FakeRunner::answering(vec![Ok((0, "", ""))]);
    store("darwin", &runner)
        .write(r#"{"k":"a\"b\\c"}"#)
        .expect("write");
    let (argv, input) = runner.call(0);
    assert_eq!(argv, ["security", "-i"]);
    assert_eq!(
        input.as_deref(),
        Some(
            "add-generic-password -U -s omo-cli -a omo-device-keys-device-keys-v1 -w \"{\\\"k\\\":\\\"a\\\\\\\"b\\\\\\\\c\\\"}\"\n"
        )
    );
    assert!(argv.iter().all(|part| !part.contains("a\\")));
}

#[test]
fn macos_write_refuses_a_value_that_would_start_another_command() {
    let runner = FakeRunner::answering(vec![]);
    let keystore = store("darwin", &runner);
    assert!(keystore.write("one\ndelete-generic-password").is_err());
    assert!(keystore.write("one\rtwo").is_err());
    assert_eq!(runner.call_count(), 0);
}

#[test]
fn macos_failures_are_one_sanitized_error() {
    let runner = FakeRunner::answering(vec![
        Ok((51, SENTINEL, SENTINEL)),
        spawn_failure(),
        Ok((1, SENTINEL, SENTINEL)),
        spawn_failure(),
    ]);
    let keystore = store("darwin", &runner);
    let refused_read = error_text(keystore.read());
    assert_eq!(error_text(keystore.read()), refused_read);
    let refused_write = error_text(keystore.write("v"));
    assert_eq!(error_text(keystore.write("v")), refused_write);
    for text in [&refused_read, &refused_write] {
        assert!(!text.contains(SENTINEL));
    }
}

#[test]
fn linux_read_treats_only_a_silent_exit_1_as_no_record() {
    let runner = FakeRunner::answering(vec![
        Ok((0, "secret-record\n", "")),
        Ok((0, "", "")),
        Ok((1, "", "")),
        Ok((1, "", SENTINEL)),
        Ok((2, "", "")),
    ]);
    let keystore = store("linux", &runner);
    assert_eq!(
        keystore.read().expect("read"),
        Some("secret-record".to_owned())
    );
    assert_eq!(keystore.read().expect("read"), None);
    assert_eq!(keystore.read().expect("read"), None);
    assert!(!error_text(keystore.read()).contains(SENTINEL));
    assert!(keystore.read().is_err());
    let (argv, input) = runner.call(0);
    assert_eq!(
        argv,
        [
            "secret-tool",
            "lookup",
            "service",
            "omo-cli",
            "account",
            "omo-device-keys-device-keys-v1"
        ]
    );
    assert_eq!(input, None);
}

#[test]
fn linux_write_sends_the_secret_on_stdin_and_never_on_argv() {
    let runner = FakeRunner::answering(vec![Ok((0, "", "")), Ok((1, "", SENTINEL))]);
    let keystore = store("linux", &runner);
    keystore.write("synthetic-secret").expect("write");
    let (argv, input) = runner.call(0);
    assert_eq!(
        argv,
        [
            "secret-tool",
            "store",
            "--label=omo device keys",
            "service",
            "omo-cli",
            "account",
            "omo-device-keys-device-keys-v1"
        ]
    );
    assert_eq!(input.as_deref(), Some("synthetic-secret"));
    assert!(argv.iter().all(|part| !part.contains("synthetic-secret")));
    assert!(!error_text(keystore.write("synthetic-secret")).contains(SENTINEL));
}

#[test]
fn windows_read_runs_dpapi_unprotect_on_the_blob_and_maps_exit_3_to_no_record() {
    let runner = FakeRunner::answering(vec![
        Ok((0, "secret-record", "")),
        Ok((3, "", "")),
        Ok((0, "", "")),
        Ok((1, "", SENTINEL)),
    ]);
    let keystore = store("win32", &runner);
    assert_eq!(
        keystore.read().expect("read"),
        Some("secret-record".to_owned())
    );
    assert_eq!(keystore.read().expect("read"), None);
    assert_eq!(keystore.read().expect("read"), None);
    assert!(!error_text(keystore.read()).contains(SENTINEL));
    let (argv, input) = runner.call(0);
    assert_eq!(
        &argv[..4],
        ["powershell", "-NoProfile", "-NonInteractive", "-Command"]
    );
    assert_eq!(
        argv[4],
        "Add-Type -AssemblyName System.Security; \
         if (-not [IO.File]::Exists('C:\\Users\\u\\AppData\\Local\\omo\\device-keys-device-keys-v1.bin')) { exit 3 } \
         $e = [IO.File]::ReadAllBytes('C:\\Users\\u\\AppData\\Local\\omo\\device-keys-device-keys-v1.bin'); \
         $b = [Security.Cryptography.ProtectedData]::Unprotect($e, $null, 'CurrentUser'); \
         [Console]::Out.Write([Text.Encoding]::UTF8.GetString($b))"
    );
    assert_eq!(input, None);
}

#[test]
fn windows_write_protects_the_secret_from_stdin_with_current_user_scope() {
    let runner = FakeRunner::answering(vec![Ok((0, "", "")), Ok((1, "", ""))]);
    let keystore = store("win32", &runner);
    keystore.write("synthetic-secret").expect("write");
    let (argv, input) = runner.call(0);
    assert_eq!(
        argv[4],
        "Add-Type -AssemblyName System.Security; \
         [IO.Directory]::CreateDirectory('C:\\Users\\u\\AppData\\Local\\omo') | Out-Null; \
         $s = [Console]::In.ReadToEnd(); \
         $b = [Text.Encoding]::UTF8.GetBytes($s); \
         $e = [Security.Cryptography.ProtectedData]::Protect($b, $null, 'CurrentUser'); \
         [IO.File]::WriteAllBytes('C:\\Users\\u\\AppData\\Local\\omo\\device-keys-device-keys-v1.bin', $e)"
    );
    assert_eq!(input.as_deref(), Some("synthetic-secret"));
    assert!(argv.iter().all(|part| !part.contains("synthetic-secret")));
    assert!(keystore.write("synthetic-secret").is_err());
}

#[test]
fn windows_blob_path_follows_the_profile_and_survives_quotes_and_odd_names() {
    let runner = FakeRunner::answering(vec![Ok((3, "", "")), Ok((3, "", ""))]);
    let mut quoted = options("win32", &runner);
    quoted.local_app_data = Some(r"C:\Users\o'neil\AppData\Local\".to_owned());
    create_os_key_store("a b/c", quoted)
        .expect("store")
        .read()
        .expect("read");
    assert!(runner.call(0).0[4].contains(
        r"[IO.File]::Exists('C:\Users\o''neil\AppData\Local\omo\device-keys-a-b-c.bin')"
    ));
    let mut fallback = options("win32", &runner);
    fallback.local_app_data = None;
    create_os_key_store("device-keys-v1", fallback)
        .expect("store")
        .read()
        .expect("read");
    assert!(runner.call(1).0[4].contains(
        r"[IO.File]::Exists('C:\Users\u\AppData\Local\omo\device-keys-device-keys-v1.bin')"
    ));
}

#[test]
fn an_unsupported_platform_is_refused_without_running_anything() {
    let runner = FakeRunner::answering(vec![]);
    for platform in ["freebsd", "aix", "android", ""] {
        let refused = error_text(create_os_key_store("k", options(platform, &runner)));
        assert!(refused.contains(&format!("on {platform}.")), "{refused}");
        assert!(refused.contains("Refusing to store private keys in plaintext."));
    }
    assert_eq!(runner.call_count(), 0);
}

#[derive(Default)]
struct FakeSecrets {
    records: Mutex<HashMap<(String, String), String>>,
    failing: AtomicBool,
}

impl SecretApi for FakeSecrets {
    fn get(&self, service: &str, name: &str) -> Result<Option<String>, SecretApiError> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(SecretApiError);
        }
        Ok(self
            .records
            .lock()
            .expect("records")
            .get(&(service.to_owned(), name.to_owned()))
            .cloned())
    }

    fn set(&self, service: &str, name: &str, value: &str) -> Result<(), SecretApiError> {
        if self.failing.load(Ordering::SeqCst) {
            return Err(SecretApiError);
        }
        self.records
            .lock()
            .expect("records")
            .insert((service.to_owned(), name.to_owned()), value.to_owned());
        Ok(())
    }
}

#[test]
fn an_injected_secret_api_replaces_the_cli_backend_on_every_supported_platform() {
    for platform in ["darwin", "linux", "win32"] {
        let runner = FakeRunner::answering(vec![]);
        let secrets = Arc::new(FakeSecrets::default());
        let mut with_secrets = options(platform, &runner);
        with_secrets.secrets = Some(secrets.clone());
        let keystore = create_os_key_store("device-keys-v1", with_secrets).expect("store");
        assert_eq!(keystore.read().expect("read"), None);
        keystore.write("synthetic-secret").expect("write");
        assert_eq!(
            keystore.read().expect("read"),
            Some("synthetic-secret".to_owned())
        );
        let records = secrets.records.lock().expect("records");
        assert_eq!(
            records.get(&("omo-cli".to_owned(), "device-keys-v1".to_owned())),
            Some(&"synthetic-secret".to_owned())
        );
        assert_eq!(runner.call_count(), 0);
    }
}

#[test]
fn a_failing_secret_api_surfaces_one_error_for_read_and_write() {
    let runner = FakeRunner::answering(vec![]);
    let secrets = Arc::new(FakeSecrets::default());
    secrets.failing.store(true, Ordering::SeqCst);
    let mut with_secrets = options("linux", &runner);
    with_secrets.secrets = Some(secrets);
    let keystore = create_os_key_store("k", with_secrets).expect("store");
    let read = error_text(keystore.read());
    assert_eq!(error_text(keystore.write("v")), read);
}

#[test]
fn an_injected_secret_api_cannot_rescue_an_unsupported_platform() {
    let runner = FakeRunner::answering(vec![]);
    let mut with_secrets = options("freebsd", &runner);
    with_secrets.secrets = Some(Arc::new(FakeSecrets::default()));
    assert!(create_os_key_store("k", with_secrets).is_err());
}

#[cfg(unix)]
mod system_runner {
    use account_core::keyring::keystore::{SecretCommandRunner, SystemSecretCommandRunner};

    fn sh(script: &str, input: Option<&str>) -> std::io::Result<(i32, String, String)> {
        let argv = ["sh".to_owned(), "-c".to_owned(), script.to_owned()];
        SystemSecretCommandRunner
            .run(&argv, input)
            .map(|result| (result.code, result.stdout, result.stderr))
    }

    #[test]
    fn stdin_reaches_the_child_and_both_streams_come_back_with_the_exit_code() {
        let (code, stdout, stderr) =
            sh("cat; echo warned >&2; exit 5", Some("synthetic-stdin")).expect("runs");
        assert_eq!(code, 5);
        assert_eq!(stdout, "synthetic-stdin");
        assert_eq!(stderr, "warned\n");
    }

    #[test]
    fn a_child_that_never_reads_stdin_still_reports_its_exit_code() {
        let big = "x".repeat(4 * 1024 * 1024);
        let (code, stdout, _) = sh("echo done", Some(&big)).expect("runs");
        assert_eq!((code, stdout.as_str()), (0, "done\n"));
    }

    #[test]
    fn a_child_that_cannot_start_or_is_killed_by_a_signal_is_an_error() {
        let missing = [String::from("/nonexistent/secret-binary")];
        assert!(SystemSecretCommandRunner.run(&missing, None).is_err());
        assert!(SystemSecretCommandRunner.run(&[], None).is_err());
        assert!(sh("kill -9 $$", None).is_err());
    }

    #[test]
    fn output_past_the_buffer_bound_is_an_error_instead_of_a_hang() {
        assert!(sh("head -c 3000000 /dev/zero", None).is_err());
        let (_, stdout, _) = sh("head -c 1000000 /dev/zero | tr '\\0' 'a'", None).expect("runs");
        assert_eq!(stdout.len(), 1_000_000);
    }
}
