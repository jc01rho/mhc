use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use account_core::keychain_helper::{
    HelperAccess, HelperAccessOptions, HelperHandle, PinFn, PinResult, SharedVerifier,
    SignatureVerdict, pin_verified_copy, resolve_helper_access,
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

fn signed_source(directory: &Path, contents: &str) -> PathBuf {
    fs::create_dir_all(directory).expect("source dir");
    let source = directory.join("omo-keychain");
    fs::write(&source, contents).expect("write source");
    source
}

fn content_check(signed: &'static str) -> SharedVerifier {
    Arc::new(move |path: &Path| {
        Ok(match fs::read_to_string(path) {
            Ok(contents) if contents == signed => SignatureVerdict::Valid,
            Ok(_) => SignatureVerdict::Invalid,
            Err(_) => SignatureVerdict::Missing,
        })
    })
}

fn valid_if_present(path: &Path) -> std::io::Result<SignatureVerdict> {
    match fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(SignatureVerdict::Valid),
        Ok(_) => Ok(SignatureVerdict::Invalid),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(SignatureVerdict::Missing),
        Err(error) => Err(error),
    }
}

fn pin_into(pins: PathBuf) -> Arc<PinFn> {
    Arc::new(move |source: &Path, verify: &SharedVerifier| {
        pin_verified_copy(source, &**verify, Some(&pins))
    })
}

fn options(verify: SharedVerifier, pins: &Path) -> HelperAccessOptions {
    HelperAccessOptions {
        verify: Some(verify),
        pin: Some(pin_into(pins.to_path_buf())),
        injected_spawner: true,
        ..HelperAccessOptions::new("a test port")
    }
}

fn ready(access: HelperAccess) -> HelperHandle {
    match access {
        HelperAccess::Ready(handle) => handle,
        HelperAccess::Missing => panic!("expected a ready helper, got missing"),
        HelperAccess::Invalid { rejected } => panic!("expected ready, got invalid {rejected:?}"),
        HelperAccess::Unavailable { reason } => panic!("expected ready, got unavailable {reason}"),
    }
}

#[test]
fn a_verified_helper_is_copied_read_only_and_the_copy_is_what_the_store_runs() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");

    let handle = ready(
        resolve_helper_access(
            &[source.clone()],
            options(content_check("signed helper"), &pins),
        )
        .expect("resolve"),
    );
    let pinned = handle
        .verified_path()
        .expect("pinned copy verifies")
        .to_path_buf();

    assert_ne!(pinned, source);
    assert_eq!(pinned.parent(), Some(pins.as_path()));
    assert_eq!(
        fs::read_to_string(&pinned).expect("read pinned"),
        "signed helper"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&pinned)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o500, "the pinned copy is read and execute only");
    }
}

#[test]
fn replacing_the_helper_at_its_original_path_never_changes_what_runs() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");
    let handle = ready(
        resolve_helper_access(
            &[source.clone()],
            options(content_check("signed helper"), &pins),
        )
        .expect("resolve"),
    );
    let first = handle.verified_path().expect("verified").to_path_buf();

    fs::write(&source, "unsigned dev build").expect("swap original");

    let after = handle
        .verified_path()
        .expect("a swap at the original path leaves the pinned copy alone")
        .to_path_buf();
    assert_eq!(after, first);
    assert_eq!(
        fs::read_to_string(&after).expect("read pinned"),
        "signed helper"
    );
    assert_eq!(
        fs::read_to_string(&source).expect("read source"),
        "unsigned dev build"
    );
}

#[test]
fn a_pinned_copy_changed_on_disk_is_refused_before_anything_runs() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");
    let handle = ready(
        resolve_helper_access(&[source], options(content_check("signed helper"), &pins))
            .expect("resolve"),
    );
    let pinned = handle.verified_path().expect("verified").to_path_buf();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&pinned, fs::Permissions::from_mode(0o700)).expect("writable copy");
    }
    fs::write(&pinned, "unsigned dev build").expect("tamper pinned copy");

    let error = handle.verified_path().expect_err("tampered copy refused");
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(error.to_string().contains("failed its signature check"));
}

#[test]
fn an_invalid_first_copy_falls_through_to_a_later_verified_one() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let invalid = signed_source(&root.path().join("first"), "unsigned");
    let valid = signed_source(&root.path().join("later"), "signed helper");

    let pinned = ready(
        resolve_helper_access(
            &[invalid, valid],
            options(content_check("signed helper"), &pins),
        )
        .expect("resolve"),
    )
    .verified_path()
    .expect("verified")
    .to_path_buf();
    assert_eq!(
        fs::read_to_string(&pinned).expect("read pinned"),
        "signed helper"
    );
}

#[test]
fn a_copy_that_fails_its_own_check_leaves_no_pin_behind_and_reports_invalid() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    let locate_then_reject: SharedVerifier = Arc::new(move |_path: &Path| {
        Ok(if counted.fetch_add(1, Ordering::SeqCst) == 0 {
            SignatureVerdict::Valid
        } else {
            SignatureVerdict::Invalid
        })
    });

    match resolve_helper_access(&[source.clone()], options(locate_then_reject, &pins))
        .expect("resolve")
    {
        HelperAccess::Invalid { rejected } => assert_eq!(rejected, vec![source]),
        _ => panic!("expected invalid"),
    }
    assert!(
        fs::read_dir(&pins).expect("list pins").next().is_none(),
        "no copy survives a failed check"
    );

    let valid: SharedVerifier = Arc::new(valid_if_present);
    assert!(matches!(
        pin_verified_copy(
            &signed_source(&root.path().join("other"), "signed helper"),
            &*valid,
            Some(&pins)
        ),
        PinResult::Pinned(_)
    ));
}

#[test]
fn a_signature_check_that_fails_during_location_is_a_typed_unavailable() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let source = signed_source(root.path(), "signed helper");
    let crashing: SharedVerifier =
        Arc::new(|_path: &Path| Err(std::io::Error::other("checker crashed")));

    match resolve_helper_access(&[source], options(crashing, &pins)).expect("resolve") {
        HelperAccess::Unavailable { reason } => assert_eq!(reason, "checker crashed"),
        _ => panic!("expected unavailable"),
    }
}

#[test]
fn no_candidate_is_missing_and_a_present_unsigned_copy_is_invalid() {
    let root = tempfile::tempdir().expect("tempdir");
    let pins = pins_dir(root.path());
    let valid: SharedVerifier = Arc::new(valid_if_present);
    assert!(matches!(
        resolve_helper_access(&[root.path().join("absent")], options(valid, &pins))
            .expect("resolve"),
        HelperAccess::Missing
    ));

    let unsigned = signed_source(root.path(), "unsigned");
    match resolve_helper_access(
        &[unsigned.clone()],
        options(content_check("signed helper"), &pins),
    )
    .expect("resolve")
    {
        HelperAccess::Invalid { rejected } => assert_eq!(rejected, vec![unsigned]),
        _ => panic!("expected invalid"),
    }
}
