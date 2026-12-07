use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use account_core::keychain_helper::{
    PinResult, SignatureVerdict, pin_verified_copy, sweep_dead_pin_dirs,
};

fn pins_dir(root: &Path) -> PathBuf {
    let pins = root.join("pins");
    fs::create_dir(&pins).expect("pins dir");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pins, fs::Permissions::from_mode(0o700)).expect("pins mode");
    }
    pins
}

fn signed_source(root: &Path, contents: &str) -> PathBuf {
    let source = root.join("omo-keychain");
    fs::write(&source, contents).expect("write source");
    source
}

fn always_valid(_path: &Path) -> std::io::Result<SignatureVerdict> {
    Ok(SignatureVerdict::Valid)
}

fn matching_source(source: &str) -> impl Fn(&Path) -> std::io::Result<SignatureVerdict> + '_ {
    move |path: &Path| {
        Ok(match fs::read_to_string(path) {
            Ok(contents) if contents == source => SignatureVerdict::Valid,
            Ok(_) => SignatureVerdict::Invalid,
            Err(_) => SignatureVerdict::Missing,
        })
    }
}

fn entries(directory: &Path) -> BTreeSet<String> {
    fs::read_dir(directory)
        .expect("list pins")
        .map(|entry| {
            entry
                .expect("entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

#[test]
fn the_same_unchanged_source_keeps_one_copy_and_a_changed_source_gets_a_new_one() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");

    let first = path_of(&pin_verified_copy(&source, &always_valid, Some(&pins)));
    let second = path_of(&pin_verified_copy(&source, &always_valid, Some(&pins)));
    assert_eq!(first, second);
    let name = first
        .file_name()
        .expect("name")
        .to_string_lossy()
        .into_owned();
    assert_eq!(name.len(), 32 + "-omo-keychain".len());
    assert_eq!(entries(&pins), BTreeSet::from([name]));

    fs::write(&source, "signed helper, new build").expect("rewrite source");
    let third = path_of(&pin_verified_copy(&source, &always_valid, Some(&pins)));
    assert_ne!(third, first);
    assert_eq!(entries(&pins).len(), 2);
}

fn path_of(result: &PinResult) -> PathBuf {
    match result {
        PinResult::Pinned(path) => path.clone(),
        other => panic!("expected a pinned copy, got {other:?}"),
    }
}

#[test]
fn a_pin_directory_that_cannot_be_written_is_a_typed_unavailable() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pins, fs::Permissions::from_mode(0o500)).expect("read-only pins");
    }
    let writable = fs::write(pins.join("probe"), b"").is_ok();
    let _ = fs::remove_file(pins.join("probe"));
    if writable {
        return;
    }
    let source = signed_source(root.path(), "signed helper");

    let result = pin_verified_copy(&source, &always_valid, Some(&pins));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pins, fs::Permissions::from_mode(0o700)).expect("restore pins");
    }
    assert!(matches!(result, PinResult::Unavailable(_)), "{result:?}");
}

#[test]
fn a_copy_whose_bytes_no_longer_verify_is_replaced_from_the_source_at_the_same_path() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");
    let first = path_of(&pin_verified_copy(&source, &always_valid, Some(&pins)));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&first, fs::Permissions::from_mode(0o700)).expect("writable copy");
    }
    fs::write(&first, "tampered").expect("tamper copy");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&first, fs::Permissions::from_mode(0o500)).expect("read-only copy");
    }

    let second = pin_verified_copy(&source, &matching_source("signed helper"), Some(&pins));
    assert_eq!(second, PinResult::Pinned(first.clone()));
    assert_eq!(
        fs::read_to_string(&first).expect("restored copy"),
        "signed helper"
    );
}

#[test]
fn a_checker_that_fails_leaves_no_copy_behind_and_the_next_attempt_runs_again() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper, throwing checker case");
    let failing = |_path: &Path| -> std::io::Result<SignatureVerdict> {
        Err(std::io::Error::other("checker crashed"))
    };

    assert_eq!(
        pin_verified_copy(&source, &failing, Some(&pins)),
        PinResult::Unavailable("checker crashed".to_string())
    );
    assert!(entries(&pins).is_empty());
    assert!(matches!(
        pin_verified_copy(&source, &always_valid, Some(&pins)),
        PinResult::Pinned(_)
    ));
}

#[test]
fn a_source_that_vanishes_before_the_copy_is_unavailable_not_a_panic() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");
    fs::remove_file(&source).expect("remove source");

    assert!(matches!(
        pin_verified_copy(&source, &always_valid, Some(&pins)),
        PinResult::Unavailable(_)
    ));
}

#[test]
fn sweeping_removes_only_the_pin_directories_of_dead_owners() {
    let root = tempfile::tempdir().expect("tempdir");
    let dead_pid = {
        let mut child = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg("exit 0")
            .spawn()
            .expect("spawn probe");
        let pid = child.id();
        child.wait().expect("reap probe");
        pid
    };
    let dead = format!("omo-keychain-{dead_pid}-aaaaaa");
    let mine = format!("omo-keychain-{}-bbbbbb", std::process::id());
    for name in [&dead, &mine] {
        fs::create_dir(root.path().join(name)).expect("pin dir");
    }
    fs::create_dir(root.path().join("omo-keychain-notapid")).expect("unrelated dir");

    assert_eq!(sweep_dead_pin_dirs(root.path()), vec![dead.clone()]);
    assert_eq!(
        entries(root.path()),
        BTreeSet::from([mine, "omo-keychain-notapid".to_string()])
    );
}

#[test]
fn a_dead_owners_copy_this_user_cannot_delete_is_skipped_and_the_sweep_goes_on() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().expect("tempdir");
    let (first_pid, second_pid) = {
        let spawn = || {
            let mut child = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg("exit 0")
                .spawn()
                .expect("spawn probe");
            let pid = child.id();
            child.wait().expect("reap probe");
            pid
        };
        (spawn(), spawn())
    };
    let stuck = root
        .path()
        .join(format!("omo-keychain-{first_pid}-stuck00"));
    let gone = root
        .path()
        .join(format!("omo-keychain-{second_pid}-gone00"));
    fs::create_dir(&stuck).expect("stuck dir");
    fs::write(stuck.join("omo-keychain"), "helper copy").expect("stuck copy");
    fs::create_dir(&gone).expect("gone dir");
    #[cfg(unix)]
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o500)).expect("read-only dir");

    let removed = sweep_dead_pin_dirs(root.path());

    #[cfg(unix)]
    fs::set_permissions(&stuck, fs::Permissions::from_mode(0o700)).expect("restore dir");
    let removed: BTreeSet<String> = removed.into_iter().collect();
    assert!(removed.contains(&format!("omo-keychain-{second_pid}-gone00")));
    assert!(!removed.contains(&format!("omo-keychain-{first_pid}-stuck00")));
}

#[test]
fn one_copy_name_is_derived_from_the_source_bytes() {
    use sha2::{Digest, Sha256};

    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");
    let digest: String = Sha256::digest(fs::read(&source).expect("read source"))
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let expected = format!("{}-omo-keychain", &digest[..32]);

    assert_eq!(
        pin_verified_copy(&source, &always_valid, Some(&pins)),
        PinResult::Pinned(pins.join(expected))
    );
}

#[test]
fn a_cached_copy_whose_recheck_fails_is_dropped_and_reported_unavailable() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper, cached recheck case");
    assert!(matches!(
        pin_verified_copy(&source, &always_valid, Some(&pins)),
        PinResult::Pinned(_)
    ));

    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let failing = move |_path: &Path| -> std::io::Result<SignatureVerdict> {
        counted.fetch_add(1, Ordering::SeqCst);
        Err(std::io::Error::other("checker crashed"))
    };
    assert_eq!(
        pin_verified_copy(&source, &failing, Some(&pins)),
        PinResult::Unavailable("checker crashed".to_string())
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(entries(&pins).is_empty());
}
