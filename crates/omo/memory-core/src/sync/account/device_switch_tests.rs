// Source: packages/memory-core/src/sync/account/device-switch.test.ts.
// Source: packages/memory-core/src/sync/account/enable-switches.test.ts.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use serde_json::{Value, json};

use super::device_switch::*;
use super::http::create_account_http;
use super::pairing_http::create_pairing_http;
use crate::sync::engine::adapters::http_transport::{
    HttpClient, HttpRequest, HttpResponse, HttpTransportOptions, StreamResponse,
};
use crate::sync::engine::error::EngineError;
use crate::sync::engine::ports::PortFuture;

struct Service {
    confirm: (u16, Value),
    enabled: Cell<bool>,
    seen: RefCell<Vec<(String, String, Value)>>,
}

impl HttpClient for Service {
    fn send(&self, request: HttpRequest) -> PortFuture<'_, HttpResponse> {
        Box::pin(async move {
            let path = request.url.replace("https://test.invalid", "");
            let body: Value = request
                .body
                .as_deref()
                .map(serde_json::from_slice)
                .transpose()?
                .unwrap_or(Value::Null);
            if path.ends_with("/sync")
                && let Some(enabled) = body["enabled"].as_bool()
            {
                self.enabled.set(enabled);
            }
            self.seen
                .borrow_mut()
                .push((request.method.to_string(), path.clone(), body));
            let (status, reply) = if path == "/v1/confirm" {
                self.confirm.clone()
            } else {
                (204, Value::Null)
            };
            Ok(HttpResponse {
                status,
                body: reply.to_string().into_bytes(),
            })
        })
    }
    fn open_stream(&self, _request: HttpRequest) -> PortFuture<'_, StreamResponse> {
        Box::pin(async { Err(EngineError::Other("unused stream".into())) })
    }
}

fn pairing(service: Rc<Service>) -> super::pairing_http::PairingHttp {
    create_pairing_http(create_account_http(HttpTransportOptions {
        base_url: "https://test.invalid".into(),
        token: Rc::new(|| Box::pin(async { Ok("token".into()) })),
        client: service,
    }))
}

#[tokio::test]
async fn disable_turns_the_service_switch_off_then_marks_only_this_device()
-> Result<(), Box<dyn std::error::Error>> {
    let pins = tempfile::tempdir()?;
    let service = Rc::new(Service {
        confirm: (200, json!({"ready":true,"token":"once"})),
        enabled: Cell::new(true),
        seen: RefCell::new(Vec::new()),
    });
    let http = pairing(service.clone());
    assert!(!is_device_sync_off(pins.path(), "acct")?);
    assert_eq!(
        disable_sync(&http, "dev 1", pins.path(), "acct").await?,
        DisableOutcome::Off
    );
    assert!(is_device_sync_off(pins.path(), "acct")?);
    assert!(!is_device_sync_off(pins.path(), "other")?);
    {
        let seen = service.seen.borrow();
        assert_eq!(seen[1].0, "PUT");
        assert_eq!(seen[1].1, "/v1/devices/dev%201/sync");
        assert_eq!(seen[1].2, json!({"enabled":false,"confirmToken":"once"}));
    }
    turn_device_sync_on(&http, "dev 1", pins.path(), "acct").await?;
    assert!(!is_device_sync_off(pins.path(), "acct")?);
    Ok(())
}

#[tokio::test]
async fn a_refused_confirmation_leaves_this_device_on() -> Result<(), Box<dyn std::error::Error>> {
    let pins = tempfile::tempdir()?;
    for confirm in [
        (200, json!({"ready":false,"code":"last_device"})),
        (403, json!({"error":{"code":"forbidden"}})),
    ] {
        let service = Rc::new(Service {
            confirm,
            enabled: Cell::new(true),
            seen: RefCell::new(Vec::new()),
        });
        let outcome = disable_sync(&pairing(service.clone()), "d", pins.path(), "acct").await?;
        assert!(matches!(outcome, DisableOutcome::Refused { .. }));
        assert_eq!(service.seen.borrow().len(), 1);
        assert!(!is_device_sync_off(pins.path(), "acct")?);
    }
    let unreachable = Rc::new(Service {
        confirm: (503, json!({})),
        enabled: Cell::new(true),
        seen: RefCell::new(Vec::new()),
    });
    assert!(
        disable_sync(&pairing(unreachable), "d", pins.path(), "acct")
            .await
            .is_err()
    );
    assert!(!is_device_sync_off(pins.path(), "acct")?);
    Ok(())
}

#[tokio::test]
async fn off_mark_only_applies_to_the_service_device_that_was_disabled()
-> Result<(), Box<dyn std::error::Error>> {
    let pins = tempfile::tempdir()?;
    let service = Rc::new(Service {
        confirm: (200, json!({"ready":true,"token":"once"})),
        enabled: Cell::new(true),
        seen: RefCell::new(Vec::new()),
    });

    assert_eq!(
        disable_sync(&pairing(service), "old-device", pins.path(), "acct").await?,
        DisableOutcome::Off
    );

    assert!(is_device_sync_off_for_device(
        pins.path(),
        "acct",
        "old-device"
    )?);
    assert!(!is_device_sync_off_for_device(
        pins.path(),
        "acct",
        "new-device"
    )?);
    assert!(!is_device_sync_off_for_device(
        pins.path(),
        "other-account",
        "old-device"
    )?);
    Ok(())
}

#[test]
fn legacy_empty_off_mark_applies_to_every_service_device() -> Result<(), Box<dyn std::error::Error>>
{
    let pins = tempfile::tempdir()?;
    let marks = pins.path().join("sync-off");
    std::fs::create_dir_all(&marks)?;
    std::fs::write(
        marks.join(crate::sync::crypto::signatures::sha256_b64(b"acct")),
        b"",
    )?;

    assert!(is_device_sync_off_for_device(
        pins.path(),
        "acct",
        "old-device"
    )?);
    assert!(is_device_sync_off_for_device(
        pins.path(),
        "acct",
        "new-device"
    )?);
    Ok(())
}

#[tokio::test]
async fn account_session_only_idles_for_the_disabled_service_device()
-> Result<(), Box<dyn std::error::Error>> {
    use super::session::{AccountSessionIdle, AccountSessionOptions, AccountSessionOutcome};
    use crate::sync::recovery::testing::device;

    let pins = tempfile::tempdir()?;
    let service = Rc::new(Service {
        confirm: (200, json!({"ready":true,"token":"once"})),
        enabled: Cell::new(true),
        seen: RefCell::new(Vec::new()),
    });
    disable_sync(&pairing(service.clone()), "old-device", pins.path(), "acct").await?;
    let requests_before_open = service.seen.borrow().len();
    let options = |service_device_id: &str| AccountSessionOptions {
        http: HttpTransportOptions {
            base_url: "https://test.invalid".into(),
            token: Rc::new(|| Box::pin(async { Ok("token".into()) })),
            client: service.clone(),
        },
        account: "acct".into(),
        service_device_id: service_device_id.into(),
        keyring: Rc::new(device(1)),
        pin_dir: pins.path().into(),
        space_id: vec![1; 16],
        peer: None,
        now: None,
    };

    let old = super::session::open_account_session(options("old-device")).await?;
    let new = super::session::open_account_session(options("new-device")).await?;

    assert!(matches!(
        old,
        AccountSessionOutcome::Idle(AccountSessionIdle::SyncOff)
    ));
    assert!(matches!(
        new,
        AccountSessionOutcome::Idle(AccountSessionIdle::NoPin)
    ));
    assert_eq!(service.seen.borrow().len(), requests_before_open);
    Ok(())
}

#[tokio::test]
async fn retry_after_a_local_mark_failure_converges_both_switches()
-> Result<(), Box<dyn std::error::Error>> {
    let pins = tempfile::tempdir()?;
    let service = Rc::new(Service {
        confirm: (200, json!({"ready":true,"token":"once"})),
        enabled: Cell::new(true),
        seen: RefCell::new(Vec::new()),
    });
    let blocking_file = pins.path().join("sync-off");
    std::fs::write(&blocking_file, b"not a directory")?;

    assert!(
        disable_sync(&pairing(service.clone()), "device", pins.path(), "acct")
            .await
            .is_err()
    );
    assert!(!service.enabled.get());
    std::fs::remove_file(&blocking_file)?;
    assert!(!is_device_sync_off_for_device(
        pins.path(),
        "acct",
        "device"
    )?);
    assert_eq!(
        disable_sync(&pairing(service.clone()), "device", pins.path(), "acct").await?,
        DisableOutcome::Off
    );
    assert!(!service.enabled.get());
    assert!(is_device_sync_off_for_device(
        pins.path(),
        "acct",
        "device"
    )?);
    Ok(())
}
