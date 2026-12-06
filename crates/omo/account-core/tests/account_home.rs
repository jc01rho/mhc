use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use account_core::account_home::{
    AccountFacts, PlatformFacts, SystemAccountFacts, SystemPlatformFacts, choose_lock_home,
    lock_directory_in, test_lock_home, user_record_home,
};

#[derive(Default)]
struct FakePlatform {
    os: &'static str,
    uid: Option<u32>,
    passwd: String,
    env: BTreeMap<String, String>,
    files: Vec<String>,
    runs: BTreeMap<String, String>,
}

impl PlatformFacts for FakePlatform {
    fn os(&self) -> &'static str {
        self.os
    }
    fn uid(&self) -> Option<u32> {
        self.uid
    }
    fn env_var(&self, key: &str) -> Option<String> {
        self.env.get(key).cloned()
    }
    fn read_file(&self, path: &str) -> std::io::Result<String> {
        if path == "/etc/passwd" {
            Ok(self.passwd.clone())
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "nope"))
        }
    }
    fn is_file(&self, path: &str) -> bool {
        self.files.iter().any(|file| file == path)
    }
    fn run(&self, command: &str, args: &[&str]) -> std::io::Result<String> {
        self.runs
            .get(&format!("{command} {}", args.join(" ")))
            .cloned()
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "nope"))
    }
}

#[test]
fn darwin_home_reads_id_p_for_the_same_uid() {
    let facts = FakePlatform {
        os: "darwin",
        uid: Some(501),
        runs: BTreeMap::from([(
            "/usr/bin/id -P".to_string(),
            "jc:********:501:20::0:0:JC:/Users/jc:/bin/zsh\n".to_string(),
        )]),
        ..FakePlatform::default()
    };
    assert_eq!(user_record_home(&facts).as_deref(), Some("/Users/jc"));
    let other_uid = FakePlatform {
        uid: Some(502),
        ..facts
    };
    assert_eq!(user_record_home(&other_uid), None);
}

fn windows_facts() -> FakePlatform {
    FakePlatform {
        os: "win32",
        env: BTreeMap::from([
            ("SystemRoot".to_string(), "C:\\Windows".to_string()),
            ("SystemDrive".to_string(), "C:".to_string()),
        ]),
        files: vec![
            "C:\\Windows\\System32\\whoami.exe".to_string(),
            "C:\\Windows\\System32\\reg.exe".to_string(),
        ],
        runs: BTreeMap::from([
            (
                "C:\\Windows\\System32\\whoami.exe /user /fo csv /nh".to_string(),
                "\"host\\jc\",\"S-1-5-21-1-2-3-1001\"\r\n".to_string(),
            ),
            (
                "C:\\Windows\\System32\\reg.exe query HKLM\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\ProfileList\\S-1-5-21-1-2-3-1001 /v ProfileImagePath".to_string(),
                "\r\n    ProfileImagePath    REG_EXPAND_SZ    %SystemDrive%\\Users\\jc\r\n".to_string(),
            ),
        ]),
        ..FakePlatform::default()
    }
}

#[test]
fn windows_profile_reads_the_registry_through_system32_tools_only() {
    assert_eq!(
        user_record_home(&windows_facts()).as_deref(),
        Some("C:\\Users\\jc")
    );
    let mut relative_root = windows_facts();
    relative_root
        .env
        .insert("SystemRoot".to_string(), "Windows".to_string());
    assert_eq!(user_record_home(&relative_root), None);
    let mut climbing_root = windows_facts();
    climbing_root
        .env
        .insert("SystemRoot".to_string(), "C:\\Windows\\..\\x".to_string());
    assert_eq!(user_record_home(&climbing_root), None);
    let mut unexpanded = windows_facts();
    unexpanded.env.remove("SystemDrive");
    assert_eq!(user_record_home(&unexpanded), None);
}

#[test]
fn the_system_lock_directory_is_created_and_left_without_a_probe() {
    let home = tempfile::tempdir().expect("tempdir");
    let directory = lock_directory_in(&home.path().to_string_lossy());
    SystemAccountFacts
        .prepare_lock_directory(&directory)
        .expect("writable");
    SystemAccountFacts
        .prepare_lock_directory(&directory)
        .expect("idempotent");
    assert!(directory.is_dir());
    assert_eq!(std::fs::read_dir(&directory).expect("list").count(), 0);
}

#[test]
fn passwd_home_finds_the_uid_record() {
    let facts = FakePlatform {
        os: "linux",
        uid: Some(1000),
        passwd: "root:x:0:0:root:/root:/bin/sh\njc:x:1000:1000:jc:/home/jc:/bin/zsh\n".to_string(),
        ..FakePlatform::default()
    };
    assert_eq!(user_record_home(&facts).as_deref(), Some("/home/jc"));
    let other = FakePlatform {
        uid: Some(1001),
        ..facts
    };
    assert_eq!(user_record_home(&other), None);
}

struct FakeAccount {
    record: Option<String>,
    home: String,
    prepared: Mutex<Vec<PathBuf>>,
    fail_prepare: bool,
    warnings: Mutex<Vec<String>>,
}

impl AccountFacts for FakeAccount {
    fn record_home(&self) -> Option<String> {
        self.record.clone()
    }
    fn homedir(&self) -> String {
        self.home.clone()
    }
    fn prepare_lock_directory(&self, directory: &Path) -> std::io::Result<()> {
        if self.fail_prepare {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "ro",
            ));
        }
        self.prepared
            .lock()
            .expect("prepared lock")
            .push(directory.to_path_buf());
        Ok(())
    }
    fn warn(&self, message: &str) {
        self.warnings
            .lock()
            .expect("warnings lock")
            .push(message.to_string());
    }
}

#[test]
fn choose_lock_home_prefers_the_record_home_and_falls_back_with_a_warning() {
    let facts = FakeAccount {
        record: Some("/record/home".to_string()),
        home: "/env/home".to_string(),
        prepared: Mutex::new(vec![]),
        fail_prepare: false,
        warnings: Mutex::new(vec![]),
    };
    assert_eq!(choose_lock_home(&facts), "/record/home");
    assert_eq!(
        facts.prepared.lock().unwrap().as_slice(),
        &[lock_directory_in("/record/home")]
    );

    let failing = FakeAccount {
        record: Some("/record/home".to_string()),
        home: "/env/home".to_string(),
        prepared: Mutex::new(vec![]),
        fail_prepare: true,
        warnings: Mutex::new(vec![]),
    };
    assert_eq!(choose_lock_home(&failing), "/env/home");
    assert_eq!(failing.warnings.lock().unwrap().len(), 1);

    let same = FakeAccount {
        record: Some("/env/home".to_string()),
        home: "/env/home".to_string(),
        prepared: Mutex::new(vec![]),
        fail_prepare: false,
        warnings: Mutex::new(vec![]),
    };
    assert_eq!(choose_lock_home(&same), "/env/home");
    assert!(same.prepared.lock().unwrap().is_empty());
}

#[test]
fn test_lock_home_needs_absolute_path_and_marker() {
    let env = |k: &str| -> Option<String> {
        if k == "OMO_TEST_CREDENTIAL_LOCK_HOME" {
            Some("/tmp/lock-home".to_string())
        } else {
            None
        }
    };
    assert_eq!(
        test_lock_home(&env, true).as_deref(),
        Some("/tmp/lock-home")
    );
    assert_eq!(test_lock_home(&env, false), None);
    let relative = |_: &str| Some("relative/path".to_string());
    assert_eq!(test_lock_home(&relative, true), None);
}

#[test]
fn lock_directory_in_appends_session_locks() {
    assert_eq!(
        lock_directory_in("/home/jc"),
        Path::new("/home/jc").join(".omo").join("session-locks")
    );
}

struct CountingAccount {
    homedir_calls: std::sync::atomic::AtomicUsize,
}

impl AccountFacts for CountingAccount {
    fn record_home(&self) -> Option<String> {
        None
    }
    fn homedir(&self) -> String {
        let call = self
            .homedir_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        format!("/env/home-{call}")
    }
    fn prepare_lock_directory(&self, _directory: &Path) -> std::io::Result<()> {
        Ok(())
    }
    fn warn(&self, _message: &str) {}
}

#[test]
fn account_home_chooses_once_and_reuses_the_choice() {
    let facts = Arc::new(CountingAccount {
        homedir_calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let previous =
        account_core::account_home::use_account_facts(Some(facts.clone() as Arc<dyn AccountFacts>));
    let first = account_core::account_home::account_home();
    let second = account_core::account_home::account_home();
    assert_eq!(first, "/env/home-0");
    assert_eq!(second, first);
    assert_eq!(
        facts
            .homedir_calls
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    account_core::account_home::use_account_facts(previous);
}

#[test]
fn the_user_home_is_userprofile_on_windows_home_elsewhere_and_the_os_answer_when_empty() {
    use account_core::account_home::user_home_dir;
    let env = |key: &str| match key {
        "HOME" => Some("/home/jc".to_string()),
        "USERPROFILE" => Some("C:\\Users\\jc".to_string()),
        _ => None,
    };
    assert_eq!(user_home_dir(&env, "win32"), "C:\\Users\\jc");
    assert_eq!(user_home_dir(&env, "linux"), "/home/jc");
    assert_eq!(user_home_dir(&env, "darwin"), "/home/jc");
    let empty = |_: &str| Some(String::new());
    let os_answer = dirs::home_dir()
        .map(|home| home.to_string_lossy().into_owned())
        .unwrap_or_default();
    assert_eq!(user_home_dir(&empty, "linux"), os_answer);
}

#[test]
fn system_platform_facts_uses_node_platform_names() {
    let os = SystemPlatformFacts.os();
    assert!(matches!(os, "darwin" | "linux" | "win32"));
}
