use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use account_core::account_home::{
    AccountFacts, PlatformFacts, SystemPlatformFacts, choose_lock_home, lock_directory_in,
    test_lock_home, user_record_home,
};

struct FakePlatform {
    os: &'static str,
    uid: Option<u32>,
    passwd: String,
}

impl PlatformFacts for FakePlatform {
    fn os(&self) -> &'static str {
        self.os
    }
    fn uid(&self) -> Option<u32> {
        self.uid
    }
    fn env_var(&self, _key: &str) -> Option<String> {
        None
    }
    fn read_file(&self, path: &str) -> std::io::Result<String> {
        if path == "/etc/passwd" {
            Ok(self.passwd.clone())
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "nope"))
        }
    }
    fn is_file(&self, _path: &str) -> bool {
        false
    }
    fn run(&self, _command: &str, _args: &[&str]) -> std::io::Result<String> {
        Err(std::io::Error::new(std::io::ErrorKind::NotFound, "nope"))
    }
}

#[test]
fn passwd_home_finds_the_uid_record() {
    let facts = FakePlatform {
        os: "linux",
        uid: Some(1000),
        passwd: "root:x:0:0:root:/root:/bin/sh\njc:x:1000:1000:jc:/home/jc:/bin/zsh\n".to_string(),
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

#[test]
fn account_home_is_chosen_once_per_process() {
    let facts: Arc<dyn AccountFacts> = Arc::new(FakeAccount {
        record: None,
        home: "/env/home".to_string(),
        prepared: Mutex::new(vec![]),
        fail_prepare: false,
        warnings: Mutex::new(vec![]),
    });
    let _previous = account_core::account_home::use_account_facts(facts);
    assert_eq!(account_core::account_home::account_home(), "/env/home");
}

#[test]
fn system_platform_facts_uses_node_platform_names() {
    let os = SystemPlatformFacts.os();
    assert!(matches!(os, "darwin" | "linux" | "win32"));
}
