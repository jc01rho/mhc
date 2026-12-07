use super::{DirectoryLock, DirectoryLockOptions};
use std::time::Duration;

const NO_WAIT: DirectoryLockOptions = DirectoryLockOptions {
    retries: 0,
    ..DirectoryLockOptions::GRANTS
};

#[test]
fn holds_a_directory_and_removes_it_on_release() {
    let root = tempfile::tempdir().expect("root");
    let path = root.path().join("state.json.lock");
    let lock = DirectoryLock::acquire(&path, &NO_WAIT).expect("lock");
    assert!(path.is_dir());
    assert!(DirectoryLock::acquire(&path, &NO_WAIT).is_err());
    lock.ensure_owned().expect("owned");
    drop(lock);
    assert!(!path.exists());
    drop(DirectoryLock::acquire(&path, &NO_WAIT).expect("reacquired"));
}

#[test]
fn breaks_a_stale_directory_but_not_a_fresh_one() {
    let root = tempfile::tempdir().expect("root");
    let path = root.path().join("state.json.lock");
    std::fs::create_dir(&path).expect("abandoned lock");
    let stale = DirectoryLockOptions {
        stale: Duration::ZERO,
        ..NO_WAIT
    };
    assert!(DirectoryLock::acquire(&path, &NO_WAIT).is_err());
    drop(DirectoryLock::acquire(&path, &stale).expect("stale lock broken"));
}

#[test]
fn replaces_an_unheld_legacy_file_lock() {
    let root = tempfile::tempdir().expect("root");
    let path = root.path().join("state.json.lock");
    std::fs::write(&path, b"").expect("legacy file lock");
    let lock = DirectoryLock::acquire(&path, &NO_WAIT).expect("legacy file cleared");
    assert!(path.is_dir());
    drop(lock);
}

#[test]
fn waits_on_a_legacy_file_lock_another_process_holds() {
    let root = tempfile::tempdir().expect("root");
    let path = root.path().join("state.json.lock");
    let legacy = std::fs::File::create(&path).expect("legacy file lock");
    legacy.lock().expect("older build holds it");
    let error = DirectoryLock::acquire(&path, &NO_WAIT)
        .err()
        .expect("held legacy lock");
    assert!(error.to_string().contains(&path.display().to_string()));
    assert!(path.is_file());
    legacy.unlock().expect("unlock");
    drop(legacy);
    drop(DirectoryLock::acquire(&path, &NO_WAIT).expect("released legacy lock"));
}

#[test]
fn a_replaced_directory_is_no_longer_owned() {
    let root = tempfile::tempdir().expect("root");
    let path = root.path().join("state.json.lock");
    let lock = DirectoryLock::acquire(&path, &NO_WAIT).expect("lock");
    std::fs::remove_dir(&path).expect("broken by another process");
    std::fs::create_dir(&path).expect("taken by another process");
    // A different mtime is how proper-lockfile tells a replacement from the directory it holds.
    filetime_in_past(&path);
    assert!(lock.ensure_owned().is_err());
    drop(lock);
    assert!(
        path.is_dir(),
        "a lost lock must not delete the new holder's directory"
    );
}

fn filetime_in_past(path: &std::path::Path) {
    let past = std::time::SystemTime::now() - Duration::from_secs(5);
    super::open_directory(path)
        .expect("directory handle")
        .set_times(std::fs::FileTimes::new().set_modified(past))
        .expect("set mtime");
}
