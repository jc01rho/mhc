use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use account_core::keychain_helper::access::HelperAccess;
use account_core::keychain_helper::approval_cache::create_approval_cache;
use account_core::keychain_helper::client::{HelperError, HelperLease, HelperReply, HelperVerb};
use account_core::keychain_helper::darwin_read::{DarwinReadDeps, HelperReadError, ReadFailure};
use account_core::keychain_helper::darwin_store::{
    DarwinSection, DarwinStoreDeps, WriteError, WriteIntent,
};

struct Lease;

impl HelperLease for Lease {
    fn hand_over(&self, _pid: u32) -> Result<(), String> {
        Ok(())
    }

    fn restore(&self) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn clear_preserves_the_error_when_own_identity_deletion_fails() {
    let deps = DarwinStoreDeps {
        read: DarwinReadDeps {
            account: "account".to_string(),
            access: HelperAccess::Ready {
                path: PathBuf::from("helper"),
                call: Arc::new(|_, _| {
                    Ok(HelperReply {
                        error: Some(HelperError::NotOwned),
                        ..HelperReply::default()
                    })
                }),
            },
            own_silent_get: Box::new(|| Ok(None)),
            cache: create_approval_cache(),
            take_prompt_lock: Box::new(|| None),
            hand_off: None,
            no_dialog: true,
            background: false,
            row8b: None,
        },
        own_overwrite: Box::new(|_| Ok(())),
        own_delete: Box::new(|_| Err(HelperReadError::new(ReadFailure::Locked, "keychain locked"))),
        notice: Box::new(|_| {}),
    };

    let result = DarwinSection::new(&deps, &Lease).clear();

    assert!(matches!(
        result,
        Err(WriteError::Read(HelperReadError {
            failure: ReadFailure::Locked,
            ..
        }))
    ));
}

#[test]
fn a_silent_read_with_no_value_still_retires_the_unreadable_item() {
    // Upstream's row 8b counts the item read only when its own identity answers a value; a silent read
    // that answers nothing leaves `lastRead` empty, so the fresh sign-in still moves the old item aside.
    let retires = Arc::new(AtomicUsize::new(0));
    let calls = retires.clone();
    let deps = DarwinStoreDeps {
        read: DarwinReadDeps {
            account: "account".to_string(),
            access: HelperAccess::Ready {
                path: PathBuf::from("helper"),
                call: Arc::new(move |request, _| {
                    if request.verb == HelperVerb::Retire {
                        calls.fetch_add(1, Ordering::SeqCst);
                        return Ok(HelperReply {
                            ok: Some(true),
                            slot: Some(0),
                            ..HelperReply::default()
                        });
                    }
                    Ok(HelperReply {
                        owned: Some(false),
                        ok: if request.verb == HelperVerb::Write {
                            Some(true)
                        } else {
                            None
                        },
                        ..HelperReply::default()
                    })
                }),
            },
            own_silent_get: Box::new(|| Ok(None)),
            cache: create_approval_cache(),
            take_prompt_lock: Box::new(|| None),
            hand_off: None,
            no_dialog: true,
            background: false,
            row8b: None,
        },
        own_overwrite: Box::new(|_| Ok(())),
        own_delete: Box::new(|_| Ok(false)),
        notice: Box::new(|_| {}),
    };

    let result = DarwinSection::new(&deps, &Lease).write("new", WriteIntent::FreshSignIn, None);

    assert!(
        result.is_ok(),
        "a fresh sign-in over an unreadable item succeeds"
    );
    assert_eq!(retires.load(Ordering::SeqCst), 1);
}

#[test]
fn fresh_sign_in_does_not_retire_an_item_when_silent_read_is_unavailable() {
    let retires = Arc::new(AtomicUsize::new(0));
    let calls = retires.clone();
    let deps = DarwinStoreDeps {
        read: DarwinReadDeps {
            account: "account".to_string(),
            access: HelperAccess::Ready {
                path: PathBuf::from("helper"),
                call: Arc::new(move |request, _| {
                    if request.verb == HelperVerb::Retire {
                        calls.fetch_add(1, Ordering::SeqCst);
                    }
                    Ok(HelperReply {
                        owned: Some(false),
                        ..HelperReply::default()
                    })
                }),
            },
            own_silent_get: Box::new(|| {
                Err(HelperReadError::new(
                    ReadFailure::InteractionUnavailable,
                    "silent read unavailable",
                ))
            }),
            cache: create_approval_cache(),
            take_prompt_lock: Box::new(|| None),
            hand_off: None,
            no_dialog: true,
            background: false,
            row8b: None,
        },
        own_overwrite: Box::new(|_| Ok(())),
        own_delete: Box::new(|_| Ok(false)),
        notice: Box::new(|_| {}),
    };

    let result = DarwinSection::new(&deps, &Lease).write("new", WriteIntent::FreshSignIn, None);

    assert!(matches!(
        result,
        Err(WriteError::Read(HelperReadError {
            failure: ReadFailure::InteractionUnavailable,
            ..
        }))
    ));
    assert_eq!(retires.load(Ordering::SeqCst), 0);
}
