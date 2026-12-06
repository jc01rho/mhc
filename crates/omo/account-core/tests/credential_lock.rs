use std::path::Path;

use account_core::credential_lock::{
    CREDENTIAL_LOCK_STALE_AFTER_MS, credential_lock_paths_in, duration, is_helper_argv0,
    same_process_holder,
};

#[test]
fn lock_paths_are_sha256_of_the_service_origin() {
    let paths = credential_lock_paths_in("https://accounts.example.com", "/home/jc").unwrap();
    assert_eq!(paths.directory, Path::new("/home/jc/.omo/session-locks"));
    let name = paths
        .lock
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(name.ends_with(".lock"));
    assert_eq!(name.len(), 64 + ".lock".len());
    assert!(
        paths
            .desktop_record
            .file_name()
            .unwrap()
            .to_string_lossy()
            .ends_with(".desktop-generation.json")
    );
    // Same origin, same paths; a path or query changes nothing.
    let again = credential_lock_paths_in("https://accounts.example.com/", "/home/jc").unwrap();
    assert_eq!(paths, again);
    assert!(credential_lock_paths_in("http://example.com", "/home/jc").is_err());
}

#[test]
fn duration_formats_spans() {
    assert_eq!(duration(500), "under a second");
    assert_eq!(duration(1_000), "1 second");
    assert_eq!(duration(61_000), "1 minute");
    assert_eq!(duration(2 * 3_600_000), "2 hours");
    assert_eq!(duration(86_400_000), "1 day");
    assert_eq!(CREDENTIAL_LOCK_STALE_AFTER_MS, 60_000);
}

#[test]
fn same_process_holder_names_pid_and_lock() {
    let err = same_process_holder("/tmp/x.lock", 2_000, 4242);
    assert!(err.message.contains("pid 4242"));
    assert!(err.message.contains("/tmp/x.lock"));
    assert!(err.message.contains("2 seconds"));
    assert!(!err.retryable);
}

#[test]
fn helper_argv0_matches_only_the_helper() {
    assert!(is_helper_argv0("omo-keychain"));
    assert!(is_helper_argv0("mhc-omo-keychain"));
    assert!(!is_helper_argv0("/usr/bin/omo-keychain"));
    assert!(!is_helper_argv0("/usr/bin/mhc-omo-keychain"));
    assert!(!is_helper_argv0("C:\\tmp\\x-omo-keychain"));
    assert!(is_helper_argv0("omo-keychain-test"));
    assert!(!is_helper_argv0("omo-keychainx"));
    assert!(!is_helper_argv0("omo"));
}
