use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use account_core::account_home::{
    AccountFacts, PlatformFacts, SystemAccountFacts, SystemPlatformFacts, TEST_LOCK_HOME_ENV,
    choose_lock_home, lock_directory_in, test_lock_home, user_record_home,
};

#[derive(Default)]
struct FakePlatform {
    os: &'static str,
    uid: Option<u32>,
    passwd: String,
    no_passwd: bool,
    env: BTreeMap<String, String>,
    files: Vec<String>,
    runs: BTreeMap<String, String>,
    spawned: Mutex<Vec<String>>,
}

impl FakePlatform {
    /// The commands `run` was asked to start, in order, whether or not they had an answer.
    fn spawned(&self) -> Vec<String> {
        self.spawned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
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
        if path == "/etc/passwd" && !self.no_passwd {
            Ok(self.passwd.clone())
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "nope"))
        }
    }
    fn is_file(&self, path: &str) -> bool {
        self.files.iter().any(|file| file == path)
    }
    fn run(&self, command: &str, args: &[&str]) -> std::io::Result<String> {
        self.spawned
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(command.to_string());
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
        facts
            .prepared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_slice(),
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
    assert_eq!(
        failing
            .warnings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        1
    );

    let same = FakeAccount {
        record: Some("/env/home".to_string()),
        home: "/env/home".to_string(),
        prepared: Mutex::new(vec![]),
        fail_prepare: false,
        warnings: Mutex::new(vec![]),
    };
    assert_eq!(choose_lock_home(&same), "/env/home");
    assert!(
        same.prepared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    );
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

/// `account_home` keeps one process-wide choice and one test-secrets marker, so the tests that
/// move either take turns.
static CHOSEN_TURNS: Mutex<()> = Mutex::new(());

fn with_chosen_home(facts: Arc<dyn AccountFacts>) -> impl Drop {
    struct Restore(Option<Arc<dyn AccountFacts>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            account_core::account_home::set_test_secrets_marked(false);
            account_core::account_home::use_account_facts(self.0.take());
        }
    }
    account_core::account_home::set_test_secrets_marked(false);
    Restore(account_core::account_home::use_account_facts(Some(facts)))
}

#[test]
fn account_home_chooses_once_and_reuses_the_choice() {
    let _turn = CHOSEN_TURNS.lock().unwrap_or_else(|e| e.into_inner());
    let facts = Arc::new(CountingAccount {
        homedir_calls: std::sync::atomic::AtomicUsize::new(0),
    });
    let _restore = with_chosen_home(facts.clone() as Arc<dyn AccountFacts>);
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
}

#[test]
fn repeated_lock_use_warns_once_and_keeps_the_fallback_path() {
    use account_core::credential_lock::credential_lock_paths;

    let _turn = CHOSEN_TURNS.lock().unwrap_or_else(|e| e.into_inner());
    let facts = Arc::new(FakeAccount {
        record: Some("/record/home".to_string()),
        home: "/env/home".to_string(),
        prepared: Mutex::new(vec![]),
        fail_prepare: true,
        warnings: Mutex::new(vec![]),
    });
    let _restore = with_chosen_home(facts.clone() as Arc<dyn AccountFacts>);
    assert_eq!(account_core::account_home::account_home(), "/env/home");
    let first = credential_lock_paths("https://accounts.example.com").expect("a lock path");
    assert_eq!(
        first.directory,
        lock_directory_in("/env/home"),
        "the lock lives under the fallback home"
    );
    let second = credential_lock_paths("https://accounts.example.com").expect("a lock path");
    assert_eq!(second, first, "a repeated lock use keeps one path");
    assert_eq!(
        facts
            .warnings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len(),
        1
    );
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

fn linux(uid: Option<u32>, passwd: &str) -> FakePlatform {
    FakePlatform {
        os: "linux",
        uid,
        passwd: passwd.to_string(),
        ..FakePlatform::default()
    }
}

fn lock_home_env(value: Option<String>) -> impl Fn(&str) -> Option<String> {
    move |key: &str| {
        if key == TEST_LOCK_HOME_ENV {
            value.clone()
        } else {
            None
        }
    }
}

#[test]
fn an_unreadable_passwd_or_an_unknown_uid_names_no_home() {
    let alice = "alice:x:501:501::/home/alice:/bin/bash\n";
    let unreadable = FakePlatform {
        no_passwd: true,
        ..linux(Some(501), alice)
    };
    assert_eq!(user_record_home(&unreadable), None);
    assert_eq!(user_record_home(&linux(None, alice)), None);
}

#[test]
fn the_first_passwd_record_naming_the_uid_decides_even_when_it_is_unusable() {
    let usable = "alice:x:501:501::/home/alice:/bin/bash\n";
    assert_eq!(
        user_record_home(&linux(Some(501), usable)).as_deref(),
        Some("/home/alice")
    );
    for first in [
        "alice:x:501\n",
        "alice:x:501:501::relative/home:/bin/bash\n",
        "alice:x:501:501:::/bin/bash\n",
    ] {
        let passwd = format!("{first}{usable}");
        assert_eq!(
            user_record_home(&linux(Some(501), &passwd)),
            None,
            "{first:?}"
        );
    }
}

#[test]
fn darwin_asks_id_p_only_and_a_failing_lookup_names_no_home() {
    let facts = FakePlatform {
        os: "darwin",
        uid: Some(501),
        runs: BTreeMap::from([(
            "/usr/bin/id -P".to_string(),
            "alice:********:501:20::0:0:Alice:/Users/alice:/bin/zsh\n".to_string(),
        )]),
        ..FakePlatform::default()
    };
    assert_eq!(user_record_home(&facts).as_deref(), Some("/Users/alice"));
    assert_eq!(facts.spawned(), ["/usr/bin/id"]);
    let failing = FakePlatform {
        os: "darwin",
        uid: Some(501),
        ..FakePlatform::default()
    };
    assert_eq!(user_record_home(&failing), None);
}

#[test]
fn the_registry_profile_ignores_userprofile_and_a_reply_without_a_sid_names_no_home() {
    let mut with_profile = windows_facts();
    with_profile
        .env
        .insert("USERPROFILE".to_string(), "D:\\scratch".to_string());
    assert_eq!(
        user_record_home(&with_profile).as_deref(),
        Some("C:\\Users\\jc")
    );
    let mut no_sid = windows_facts();
    no_sid.runs.insert(
        "C:\\Windows\\System32\\whoami.exe /user /fo csv /nh".to_string(),
        "no sid here".to_string(),
    );
    assert_eq!(user_record_home(&no_sid), None);
}

#[test]
fn only_the_system32_copies_of_whoami_and_reg_run_never_a_bare_name() {
    let facts = windows_facts();
    assert_eq!(user_record_home(&facts).as_deref(), Some("C:\\Users\\jc"));
    assert_eq!(
        facts.spawned(),
        [
            "C:\\Windows\\System32\\whoami.exe",
            "C:\\Windows\\System32\\reg.exe"
        ]
    );
}

#[test]
fn a_missing_or_invalid_system_root_or_a_missing_tool_means_no_lookup_at_all() {
    let lookup = |root: Option<&str>, files: Vec<String>| {
        let mut facts = windows_facts();
        facts.env.remove("SystemRoot");
        if let Some(root) = root {
            facts.env.insert("SystemRoot".to_string(), root.to_string());
        }
        facts.files = files;
        (user_record_home(&facts), facts.spawned())
    };
    let tools_under = |root: &str| {
        vec![
            format!("{root}\\System32\\whoami.exe"),
            format!("{root}\\System32\\reg.exe"),
        ]
    };
    for root in [
        "",
        "Windows",
        "\\\\server\\share\\Windows",
        "C:\\Windows\\..\\repo",
    ] {
        let (home, spawned) = lookup(Some(root), tools_under(root));
        assert_eq!((home, spawned.is_empty()), (None, true), "{root:?}");
    }
    let (home, spawned) = lookup(None, tools_under("C:\\Windows"));
    assert_eq!((home, spawned.is_empty()), (None, true));
    let (home, spawned) = lookup(Some("C:\\Windows"), Vec::new());
    assert_eq!((home, spawned.is_empty()), (None, true));
    let only_whoami = vec!["C:\\Windows\\System32\\whoami.exe".to_string()];
    let (home, spawned) = lookup(Some("C:\\Windows"), only_whoami);
    assert_eq!((home, spawned.is_empty()), (None, true));
}

#[test]
fn a_platform_without_a_user_record_lookup_names_none() {
    let freebsd = FakePlatform {
        os: "freebsd",
        uid: Some(501),
        ..FakePlatform::default()
    };
    assert_eq!(user_record_home(&freebsd), None);
}

#[test]
fn the_sid_is_the_last_match_so_an_account_named_like_one_never_picks_another_profile() {
    let mut facts = windows_facts();
    facts.runs.insert(
        "C:\\Windows\\System32\\whoami.exe /user /fo csv /nh".to_string(),
        "\"host\\S-1-5-18\",\"S-1-5-21-1-2-3-1001\"\r\n".to_string(),
    );
    assert_eq!(user_record_home(&facts).as_deref(), Some("C:\\Users\\jc"));
}

#[test]
fn without_a_record_home_the_homedir_stays_and_nothing_is_probed() {
    let facts = FakeAccount {
        record: None,
        home: "/env/home".to_string(),
        prepared: Mutex::new(vec![]),
        fail_prepare: false,
        warnings: Mutex::new(vec![]),
    };
    assert_eq!(choose_lock_home(&facts), "/env/home");
    assert!(
        facts
            .prepared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    );
    assert!(
        facts
            .warnings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
    );
}

#[test]
fn an_unusable_record_home_warns_once_naming_both_homes_and_the_reason() {
    let facts = FakeAccount {
        record: Some("/record/home".to_string()),
        home: "/env/home".to_string(),
        prepared: Mutex::new(vec![]),
        fail_prepare: true,
        warnings: Mutex::new(vec![]),
    };
    assert_eq!(choose_lock_home(&facts), "/env/home");
    let warnings = facts.warnings.lock().unwrap_or_else(|e| e.into_inner());
    assert_eq!(warnings.len(), 1);
    for expected in ["/record/home", "/env/home", "(ro)"] {
        assert!(
            warnings[0].contains(expected),
            "{expected}: {}",
            warnings[0]
        );
    }
}

#[test]
fn a_test_lock_home_is_honored_for_a_path_absolute_on_either_platform_and_only_with_the_marker() {
    for home in [
        "/tmp/child-home",
        "C:\\tmp\\child-home",
        "D:/tmp/child-home",
        "\\\\server\\share\\home",
        "\\tmp\\home",
    ] {
        let env = lock_home_env(Some(home.to_string()));
        assert_eq!(test_lock_home(&env, true).as_deref(), Some(home), "{home}");
        assert_eq!(test_lock_home(&env, false), None, "{home}");
    }
}

#[test]
fn an_unset_empty_or_relative_test_lock_home_is_ignored() {
    for value in [
        None,
        Some(""),
        Some("relative/home"),
        Some("C:relative"),
        Some("tmp\\home"),
    ] {
        let env = lock_home_env(value.map(str::to_string));
        assert_eq!(test_lock_home(&env, true), None, "{value:?}");
    }
}
