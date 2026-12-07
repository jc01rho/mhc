use std::path::PathBuf;
use std::sync::Arc;

use account_core::keychain_helper::access::HelperAccess;
use account_core::keychain_helper::approval_cache::create_approval_cache;
use account_core::keychain_helper::client::{HelperError, HelperLease, HelperReply};
use account_core::keychain_helper::darwin_read::{DarwinReadDeps, HelperReadError, ReadFailure};
use account_core::keychain_helper::darwin_store::{DarwinSection, DarwinStoreDeps, WriteError};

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
