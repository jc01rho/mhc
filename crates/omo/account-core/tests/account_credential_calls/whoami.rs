use std::cell::RefCell;

use account_core::calls::audit::CallFailure;
use account_core::calls::outcome::CallOutcome;
use account_core::calls::whoami::{AccountRead, WhoAmIDependencies, WhoAmISession, account_whoami};
use account_core::protocol::DeviceRef;

struct Session {
    calls: RefCell<Vec<String>>,
    body: Result<serde_json::Value, CallFailure>,
}

impl WhoAmISession for Session {
    fn access_token(&self) -> Result<String, CallFailure> {
        Ok("access-token".to_string())
    }

    fn request(
        &self,
        path: &str,
        headers: Vec<(String, String)>,
    ) -> Result<serde_json::Value, CallFailure> {
        self.calls.borrow_mut().push(format!(
            "{path} {}",
            headers
                .iter()
                .map(|(name, value)| format!("{name}:{value}"))
                .collect::<Vec<_>>()
                .join(",")
        ));
        self.body.clone()
    }
}

fn device() -> DeviceRef {
    DeviceRef {
        id: "dev-a".to_string(),
        name: "dev-a-name".to_string(),
    }
}

fn run(
    session: &Session,
) -> CallOutcome<account_core::calls::whoami::WhoAmIRead, account_core::calls::whoami::WhoAmIRefusal>
{
    let deps = WhoAmIDependencies {
        read_device: &|| Ok(Some(device())),
        session,
    };
    account_whoami(&deps).expect("answered")
}

#[test]
fn given_a_stored_device_then_the_account_is_read_once_with_the_sync_headers_and_the_email_comes_back()
 {
    let session = Session {
        calls: RefCell::new(Vec::new()),
        body: Ok(serde_json::json!({
            "user": { "email": "a@example.test" },
            "account": { "id": "acct-1" }
        })),
    };
    let CallOutcome::Ok(read) = run(&session) else {
        panic!("read")
    };
    assert_eq!(read.device.id, "dev-a");
    assert_eq!(
        read.account,
        AccountRead::Read {
            email: Some("a@example.test".to_string()),
            account_id: Some("acct-1".to_string()),
        }
    );
    let calls = session.calls.borrow();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].starts_with("/v1/me "));
    assert!(calls[0].contains("omo-contract-version:"));
    assert!(calls[0].contains("authorization:Bearer access-token"));
}

#[test]
fn given_a_read_that_fails_then_the_device_comes_back_with_the_failure_and_no_refusal() {
    let session = Session {
        calls: RefCell::new(Vec::new()),
        body: Err(CallFailure::Other("offline".to_string())),
    };
    let CallOutcome::Ok(read) = run(&session) else {
        panic!("read")
    };
    assert_eq!(read.device.id, "dev-a");
    assert!(matches!(read.account, AccountRead::Unread { .. }));
}

#[test]
fn given_nobody_signed_in_then_it_is_refused_as_signed_out_without_a_request() {
    let session = Session {
        calls: RefCell::new(Vec::new()),
        body: Ok(serde_json::json!({})),
    };
    let deps = WhoAmIDependencies {
        read_device: &|| Ok(None),
        session: &session,
    };
    let answer = account_whoami(&deps).expect("answered");
    assert_eq!(answer.code(), Some("signed_out"));
    assert!(session.calls.borrow().is_empty());
}

#[test]
fn the_signed_out_message_names_the_first_sign_in_step() {
    let message = account_core::calls::whoami::not_signed_in_message();
    assert!(message.starts_with("Not signed in. "));
    assert!(!message.is_empty());
}
