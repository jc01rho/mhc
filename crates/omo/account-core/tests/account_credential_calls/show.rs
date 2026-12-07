use std::cell::RefCell;

use account_core::calls::audit::CallFailure;
use account_core::calls::outcome::CallOutcome;
use account_core::calls::show::{
    AccountShown, ShowDependencies, ShowStore, SyncState, account_show,
};
use account_core::protocol::Credentials;

use crate::support::{LATER, credential, credential_with};

const API: &str = "https://api.example.test";

struct Store {
    current: Option<Credentials>,
    storage: Option<String>,
    unreadable: bool,
}

impl ShowStore for Store {
    fn read(&self) -> Result<Option<Credentials>, CallFailure> {
        if self.unreadable {
            return Err(CallFailure::CredentialStore("unreadable".to_string()));
        }
        Ok(self.current.clone())
    }

    fn storage(&self) -> Option<String> {
        self.storage.clone()
    }
}

fn run(
    store: &Store,
    home: &str,
    account: Option<&str>,
) -> CallOutcome<AccountShown, account_core::calls::show::ShowRefusal> {
    let deps = ShowDependencies {
        api: API,
        store,
        home: Some(home),
        sync_state: &|_: &str| SyncState::Joined,
        recovery_clock: None,
    };
    account_show(&deps, account).expect("the store answered")
}

fn store(current: Option<Credentials>, storage: Option<&str>) -> Store {
    Store {
        current,
        storage: storage.map(str::to_string),
        unreadable: false,
    }
}

#[test]
fn given_a_stored_sign_in_then_the_answer_names_the_device_the_refresh_state_the_sync_pin_and_the_storage()
 {
    let answer = run(
        &store(Some(credential("dev-a", LATER)), Some("file")),
        "/home/x",
        Some("acct-1"),
    );
    let CallOutcome::Ok(AccountShown::SignedIn {
        device,
        refresh_state,
        sync,
        storage,
    }) = answer
    else {
        panic!("signed in")
    };
    assert_eq!(device.id, "dev-a");
    assert_eq!(refresh_state, "ok");
    assert_eq!(sync, Some(SyncState::Joined));
    assert_eq!(storage.as_deref(), Some("file"));
}

#[test]
fn given_nobody_signed_in_then_the_answer_is_signed_out_with_the_marker_the_caller_kept() {
    let home = tempfile::tempdir().expect("home");
    let answer = run(
        &store(None, Some("omo")),
        &home.path().to_string_lossy(),
        None,
    );
    let CallOutcome::Ok(AccountShown::SignedOut {
        signed_out,
        sync,
        storage,
    }) = answer
    else {
        panic!("signed out")
    };
    assert!(signed_out.is_none());
    assert!(sync.is_none());
    assert_eq!(storage.as_deref(), Some("omo"));
}

#[test]
fn given_an_uncertain_refresh_state_with_no_attempt_then_it_is_reported_as_expired() {
    let mut value = credential("dev-a", LATER);
    value.refresh_state = Some("uncertain".to_string());
    let CallOutcome::Ok(AccountShown::SignedIn { refresh_state, .. }) =
        run(&store(Some(value), None), "/home/x", None)
    else {
        panic!("signed in")
    };
    assert_eq!(refresh_state, "expired");
}

#[test]
fn given_an_exhausted_attempt_then_it_is_reported_as_expired() {
    let value = credential_with(
        "dev-a",
        LATER,
        serde_json::json!({ "refreshState": "uncertain", "refreshAttempt": { "state": "exhausted" } }),
    );
    let CallOutcome::Ok(AccountShown::SignedIn { refresh_state, .. }) =
        run(&store(Some(value), None), "/home/x", None)
    else {
        panic!("signed in")
    };
    assert_eq!(refresh_state, "expired");
}

#[test]
fn given_an_attempt_whose_owner_is_missing_then_it_is_reported_as_expired() {
    let value = credential_with(
        "dev-a",
        LATER,
        serde_json::json!({ "refreshState": "uncertain", "refreshAttempt": { "id": "x" } }),
    );
    let CallOutcome::Ok(AccountShown::SignedIn { refresh_state, .. }) =
        run(&store(Some(value), None), "/home/x", None)
    else {
        panic!("signed in")
    };
    assert_eq!(refresh_state, "expired");
}

#[test]
fn given_a_stored_refresh_state_that_is_not_uncertain_then_it_is_reported_as_it_is() {
    let mut value = credential("dev-a", LATER);
    value.refresh_state = None;
    let CallOutcome::Ok(AccountShown::SignedIn { refresh_state, .. }) =
        run(&store(Some(value), None), "/home/x", None)
    else {
        panic!("signed in")
    };
    assert_eq!(refresh_state, "ok");
}

#[test]
fn given_an_empty_account_then_it_is_refused_as_invalid_account() {
    let store = store(Some(credential("dev-a", LATER)), None);
    let deps = ShowDependencies {
        api: API,
        store: &store,
        home: Some("/home/x"),
        sync_state: &|_: &str| SyncState::NotJoined,
        recovery_clock: None,
    };
    let answer = account_show(&deps, Some("")).expect("answered");
    assert_eq!(answer.code(), Some("invalid_account"));
}
