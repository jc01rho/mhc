// Source: packages/memory-core/src/sync/recovery/recover-membership.test.ts.
// Source: packages/memory-core/src/sync/account/testing/chain-wire-server.test-support.ts.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};

use serde_json::{Value, json};

use super::{RecoveryHttpOptions, create_account_recovery_http};
use crate::sync::{
    contract_version::{SYNC_CAPABILITIES, SYNC_CONTRACT_VERSION},
    engine::{
        adapters::http_transport::{HttpClient, HttpRequest, HttpResponse, StreamResponse},
        error::EngineError,
        ports::PortFuture,
    },
    recovery::{
        RecoveryError,
        ports::{KeyringAppendRequest, RecoveryTransport, TransportRefusal},
    },
};

#[derive(Default)]
struct RecoveryService {
    requests: AtomicUsize,
    unavailable: AtomicBool,
}

impl HttpClient for RecoveryService {
    fn send(&self, request: HttpRequest) -> PortFuture<'_, HttpResponse> {
        Box::pin(async move {
            let number = self.requests.fetch_add(1, Ordering::SeqCst) + 1;
            let authorization = format!("Bearer token-{number}");
            let header = |name: &str| {
                request
                    .headers
                    .iter()
                    .find(|(key, _)| key.eq_ignore_ascii_case(name))
                    .map(|(_, value)| value.as_str())
            };
            let permitted = header("authorization") == Some(authorization.as_str())
                && header("omo-contract-version") == Some(SYNC_CONTRACT_VERSION)
                && header("omo-sync-capabilities")
                    .unwrap_or("")
                    .split(',')
                    .map(str::trim)
                    .any(|capability| capability == SYNC_CAPABILITIES);
            let (status, body) = if !permitted {
                (401, json!({"error":{"code":"unauthorized"}}))
            } else if self.unavailable.load(Ordering::SeqCst) {
                (503, json!({"error":{"code":"unavailable"}}))
            } else {
                match (request.method, request.url.as_str()) {
                    ("GET", "https://test.invalid/v1/sync/keys") => {
                        (200, json!({"entries":[{"seq":1}]}))
                    }
                    ("GET", "https://test.invalid/v1/sync/entries?after=0") => {
                        (200, json!({"entries":[{"seq":2}]}))
                    }
                    ("GET", "https://test.invalid/v1/sync/recovery-wraps") => {
                        (200, json!({"wraps":"malformed"}))
                    }
                    ("PUT", "https://test.invalid/v1/sync/keys") => {
                        let body: Value =
                            serde_json::from_slice(request.body.as_deref().unwrap_or_default())?;
                        let appended = body["record"]["kind"] == "recovery-key"
                            && body["base_seq"] == 5
                            && body["link"] == "link"
                            && body["keyring_link"] == "keyring-link"
                            && body["record_sig"] == "signature"
                            && body["wraps"] == json!([]);
                        if appended {
                            (200, json!({"seq":6}))
                        } else {
                            (400, json!({"error":{"code":"malformed_appended_body"}}))
                        }
                    }
                    ("POST", "https://test.invalid/v1/sync/recovery/join") => {
                        let body: Value =
                            serde_json::from_slice(request.body.as_deref().unwrap_or_default())?;
                        if body["record"]["kind"] == "recovery-key"
                            && body["base_seq"] == 5
                            && body["link"] == "link"
                            && body["keyring_link"] == "keyring-link"
                            && body["record_sig"] == "signature"
                            && body["wraps"] == json!([])
                        {
                            (409, json!({"error":{"code":"stale_base"}}))
                        } else {
                            (400, json!({"error":{"code":"malformed_join_body"}}))
                        }
                    }
                    _ => (404, json!({"error":{"code":"not_found"}})),
                }
            };
            Ok(HttpResponse {
                status,
                body: body.to_string().into_bytes(),
            })
        })
    }

    fn open_stream(&self, _: HttpRequest) -> PortFuture<'_, StreamResponse> {
        Box::pin(async { Err(EngineError::Network) })
    }
}

#[tokio::test]
async fn recovery_http_preserves_routes_tokens_refusals_and_untrusted_lists()
-> Result<(), Box<dyn std::error::Error>> {
    let service = Arc::new(RecoveryService::default());
    let tokens = Arc::new(AtomicUsize::new(0));
    let token_count = Arc::clone(&tokens);
    let transport = create_account_recovery_http(RecoveryHttpOptions {
        base_url: "https://test.invalid".into(),
        token: Arc::new(move || {
            let number = token_count.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move { Ok(format!("token-{number}")) })
        }),
        client: service.clone(),
    });
    let request = KeyringAppendRequest {
        record: json!({"kind":"recovery-key"}),
        base_seq: 5,
        link: "link".into(),
        keyring_link: "keyring-link".into(),
        record_sig: "signature".into(),
        wraps: Vec::new(),
    };

    assert_eq!(transport.list_keys().await?, json!([{"seq":1}]));
    assert_eq!(transport.list_entries().await?, json!([{"seq":2}]));
    assert_eq!(transport.list_recovery_wraps().await?, Value::Null);
    assert_eq!(transport.append_keys(request.clone()).await?, Ok(6));
    assert_eq!(
        transport.recovery_join(request).await?,
        Err(TransportRefusal::StaleBase)
    );
    service.unavailable.store(true, Ordering::SeqCst);
    let Err(RecoveryError::Port(error)) = transport.list_keys().await else {
        panic!("service failure must reach the recovery caller");
    };
    assert!(matches!(
        error.downcast_ref::<EngineError>(),
        Some(EngineError::Account(error))
            if error.status == 503 && error.code == "unavailable"
    ));
    assert_eq!(tokens.load(Ordering::SeqCst), 6);
    Ok(())
}

#[tokio::test]
async fn a_token_failure_does_not_send_a_recovery_request() {
    let service = Arc::new(RecoveryService::default());
    let transport = create_account_recovery_http(RecoveryHttpOptions {
        base_url: "https://test.invalid".into(),
        token: Arc::new(|| Box::pin(async { Err(EngineError::Auth) })),
        client: service.clone(),
    });

    let result = transport.list_keys().await;

    assert!(matches!(
        result,
        Err(RecoveryError::Port(error))
            if matches!(error.downcast_ref::<EngineError>(), Some(EngineError::Auth))
    ));
    assert_eq!(service.requests.load(Ordering::SeqCst), 0);
}
