use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use account_core::keychain_helper::{SignatureChecker, SignatureVerdict};

fn helper_file(directory: &Path, contents: &str) -> std::path::PathBuf {
    let path = directory.join("omo-keychain");
    fs::write(&path, contents).expect("write helper");
    path
}

#[test]
fn an_unchanged_file_is_checked_once_and_a_rewritten_one_is_checked_again() {
    let directory = tempfile::tempdir().expect("tempdir");
    let helper = helper_file(directory.path(), "signed helper");
    let checks = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&checks);
    let checker = SignatureChecker::new(
        move |path: &Path, _requirement: &str| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(fs::read_to_string(path)? == "signed helper")
        },
        "test requirement",
    );

    assert_eq!(
        checker.verify(&helper).expect("first check"),
        SignatureVerdict::Valid
    );
    assert_eq!(
        checker.verify(&helper).expect("cached check"),
        SignatureVerdict::Valid
    );
    assert_eq!(checks.load(Ordering::SeqCst), 1);

    fs::write(&helper, "unsigned dev build").expect("rewrite helper");
    assert_eq!(
        checker.verify(&helper).expect("second check"),
        SignatureVerdict::Invalid
    );
    assert_eq!(checks.load(Ordering::SeqCst), 2);
}

#[test]
fn a_missing_file_is_reported_without_running_the_checker() {
    let directory = tempfile::tempdir().expect("tempdir");
    let checks = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&checks);
    let checker = SignatureChecker::new(
        move |_path: &Path, _requirement: &str| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        },
        "test requirement",
    );

    assert_eq!(
        checker
            .verify(&directory.path().join("absent"))
            .expect("missing check"),
        SignatureVerdict::Missing
    );
    assert_eq!(checks.load(Ordering::SeqCst), 0);
}

#[test]
fn a_file_changed_while_its_check_ran_is_never_recorded_as_valid() {
    let directory = tempfile::tempdir().expect("tempdir");
    let helper = helper_file(directory.path(), "signed helper");
    let swapped = helper.clone();
    let checker = SignatureChecker::new(
        move |_path: &Path, _requirement: &str| {
            fs::write(&swapped, "unsigned dev build, same length")?;
            Ok(true)
        },
        "test requirement",
    );

    assert_eq!(
        checker.verify(&helper).expect("racy check"),
        SignatureVerdict::Invalid
    );
}

#[test]
fn a_checker_that_fails_returns_the_error_instead_of_a_verdict() {
    let directory = tempfile::tempdir().expect("tempdir");
    let helper = helper_file(directory.path(), "signed helper");
    let checker = SignatureChecker::new(
        |_path: &Path, _requirement: &str| Err(std::io::Error::other("checker crashed")),
        "test requirement",
    );

    let error = checker.verify(&helper).expect_err("checker crashed");
    assert_eq!(error.to_string(), "checker crashed");
}
