//! omo `session-machine-reconcile.test.ts` at the layer this crate owns: `reconcile_device` is
//! driven directly, the service is an in-memory device list, and the budget is a token the test
//! cancels once the step under test is waiting. The cases that need `createSession` (the refresh
//! that carries the token back, the credential lock) belong to the session module.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use account_core::credential_owner::CredentialOwner;
use account_core::machine_reconcile::{
    BoxError, MachineIdentity, Method, ReconcileOptions, ServiceFuture, ServiceRequest, TextFuture,
    UnitFuture, machine_refusal_path, reconcile_device, staging_path,
};
use account_core::protocol::Credentials;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, Verifier};
use futures::channel::oneshot;
use futures::executor::block_on;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::support::{
    ACCOUNT_ID, API, DAY_MS, DEVICE_ID, DIGEST, NOW_MS, OTHER_DIGEST, credentials, locked, machine,
    refusal, signing_key,
};

type RequestFn = dyn Fn(ServiceRequest) -> ServiceFuture + Send + Sync;
type AccountFn = dyn Fn(String) -> TextFuture + Send + Sync;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BindAnswer {
    Bound,
    MachineExists,
    Unavailable,
}

#[derive(Clone)]
struct Bind {
    body: Value,
    verified: bool,
}

struct State {
    name: String,
    bound: Option<bool>,
    answer: BindAnswer,
    others: Vec<Value>,
    requests: Vec<ServiceRequest>,
    binds: Vec<Bind>,
    renames: Vec<(String, Value)>,
}

/// The device list of one account as the service keeps it: this device's row, another bound
/// device, and whatever odd rows a test adds.
struct DeviceService {
    state: Mutex<State>,
}

fn bind_is_signed(body: &Value) -> bool {
    let issued_at = body["issuedAt"].to_string();
    let signed = [
        "omo-machine-bind-v1",
        API,
        ACCOUNT_ID,
        DEVICE_ID,
        body["machineDigest"].as_str().unwrap_or_default(),
        issued_at.as_str(),
    ]
    .join("\n");
    let Some(signature) = body["signature"]
        .as_str()
        .and_then(|text| URL_SAFE_NO_PAD.decode(text).ok())
        .and_then(|bytes| Signature::from_slice(&bytes).ok())
    else {
        return false;
    };
    signing_key()
        .verifying_key()
        .verify(signed.as_bytes(), &signature)
        .is_ok()
}

impl DeviceService {
    fn new(name: &str, bound: Option<bool>, answer: BindAnswer) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                name: name.to_owned(),
                bound,
                answer,
                others: Vec::new(),
                requests: Vec::new(),
                binds: Vec::new(),
                renames: Vec::new(),
            }),
        })
    }

    fn handle(&self, request: &ServiceRequest) -> Result<Value, BoxError> {
        let mut state = locked(&self.state);
        state.requests.push(request.clone());
        let body: Value = request
            .body
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok())
            .unwrap_or(Value::Null);
        match (request.method, request.path.as_str()) {
            (Method::Get, "/v1/devices") => {
                let mut own = json!({
                    "id": DEVICE_ID,
                    "name": state.name,
                    "current": true,
                    "revokedAt": null,
                });
                if let Some(bound) = state.bound {
                    own["machineBound"] = json!(bound);
                }
                let mut devices = state.others.clone();
                devices.push(own);
                devices.push(json!({
                    "id": "device-other",
                    "name": "other",
                    "current": false,
                    "revokedAt": null,
                    "machineBound": true,
                }));
                Ok(json!({ "devices": devices, "browsers": [] }))
            }
            (Method::Put, "/v1/devices/current/machine") => {
                let verified = bind_is_signed(&body);
                state.binds.push(Bind { body, verified });
                match state.answer {
                    BindAnswer::MachineExists => return Err(refusal("machine_exists", 409)),
                    BindAnswer::Unavailable => return Err(refusal("unavailable", 503)),
                    BindAnswer::Bound => {}
                }
                state.bound = Some(true);
                Ok(json!({ "deviceId": DEVICE_ID }))
            }
            (Method::Patch, path) if path.starts_with("/v1/devices/") => {
                if let Some(name) = body.get("name").and_then(Value::as_str) {
                    state.name = name.to_owned();
                }
                state.renames.push((path.to_owned(), body));
                Ok(Value::Null)
            }
            _ => Err(refusal("not_found", 404)),
        }
    }

    fn requests(&self) -> Vec<ServiceRequest> {
        locked(&self.state).requests.clone()
    }

    fn binds(&self) -> Vec<Bind> {
        locked(&self.state).binds.clone()
    }

    fn renames(&self) -> Vec<(String, Value)> {
        locked(&self.state).renames.clone()
    }

    fn set_others(&self, others: Vec<Value>) {
        locked(&self.state).others = others;
    }
}

fn summary(requests: &[ServiceRequest]) -> Vec<String> {
    requests
        .iter()
        .map(|request| format!("{} {}", request.method.as_str(), request.path))
        .collect()
}

fn header<'a>(request: &'a ServiceRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

/// One refresh's fix-up with everything it is handed: the stored sign-in, this machine, the
/// budget token, and the log and the rename record it writes to.
struct Fixup {
    service: Arc<DeviceService>,
    credentials: Credentials,
    machine: MachineIdentity,
    account_of: Box<AccountFn>,
    now_ms: i64,
    signal: CancellationToken,
    lines: Arc<Mutex<Vec<String>>>,
    renamed: Arc<Mutex<Vec<String>>>,
    refusal_path: PathBuf,
    _home: tempfile::TempDir,
}

impl Fixup {
    fn new(service: &Arc<DeviceService>, stored_name: &str) -> Self {
        let home = tempfile::tempdir().expect("a temporary home");
        let refusal_path = machine_refusal_path(
            home.path().to_str().expect("a UTF-8 temporary path"),
            "credential-1",
        );
        Self {
            service: Arc::clone(service),
            credentials: credentials(stored_name),
            machine: machine(Some(DIGEST)),
            account_of: Box::new(|_token: String| -> TextFuture {
                Box::pin(async { Ok(Some(ACCOUNT_ID.to_owned())) })
            }),
            now_ms: NOW_MS,
            signal: CancellationToken::new(),
            lines: Arc::default(),
            renamed: Arc::default(),
            refusal_path,
            _home: home,
        }
    }

    async fn run_with(&self, request: &RequestFn) {
        let lines = Arc::clone(&self.lines);
        let log = move |line: &str| locked(&lines).push(line.to_owned());
        let renamed = Arc::clone(&self.renamed);
        let record = move |name: String| -> UnitFuture {
            locked(&renamed).push(name);
            Box::pin(async { Ok(()) })
        };
        reconcile_device(ReconcileOptions {
            api: API,
            credentials: &self.credentials,
            machine: &self.machine,
            now_ms: self.now_ms,
            request,
            account_of: self.account_of.as_ref(),
            renamed: &record,
            refusal_path: &self.refusal_path,
            log: &log,
            signal: &self.signal,
        })
        .await;
    }

    fn run(&self) {
        let service = Arc::clone(&self.service);
        let request = move |request: ServiceRequest| -> ServiceFuture {
            let service = Arc::clone(&service);
            Box::pin(async move { service.handle(&request) })
        };
        block_on(self.run_with(&request));
    }

    fn lines(&self) -> Vec<String> {
        locked(&self.lines).clone()
    }

    fn renamed(&self) -> Vec<String> {
        locked(&self.renamed).clone()
    }
}

fn own_row(name: &str, fields: Value) -> Value {
    let mut row = json!({
        "id": DEVICE_ID,
        "name": name,
        "current": true,
        "revokedAt": null,
    });
    if let (Some(row), Some(fields)) = (row.as_object_mut(), fields.as_object()) {
        row.extend(fields.clone());
    }
    row
}

/// A service that answers the device list with `own` and every other request with `null`,
/// recording each request it sees.
fn scripted(own: Value) -> (Box<RequestFn>, Arc<Mutex<Vec<ServiceRequest>>>) {
    let seen: Arc<Mutex<Vec<ServiceRequest>>> = Arc::default();
    let log = Arc::clone(&seen);
    let request = move |request: ServiceRequest| -> ServiceFuture {
        locked(&log).push(request.clone());
        let reply = if request.method == Method::Get {
            json!({ "devices": [own.clone()] })
        } else {
            Value::Null
        };
        Box::pin(async move { Ok(reply) })
    };
    let request: Box<RequestFn> = Box::new(request);
    (request, seen)
}

/// Like `scripted`, but the one request with `method` waits for the test: it tells the test it
/// has been asked, answers only once the test releases it, and then answers with `outcome`.
struct Gated {
    request: Box<RequestFn>,
    seen: Arc<Mutex<Vec<ServiceRequest>>>,
    asked: oneshot::Receiver<()>,
    release: oneshot::Sender<()>,
}

fn gated(own: Value, method: Method, outcome: fn() -> Result<Value, BoxError>) -> Gated {
    let seen: Arc<Mutex<Vec<ServiceRequest>>> = Arc::default();
    let log = Arc::clone(&seen);
    let (asked_tx, asked) = oneshot::channel::<()>();
    let (release, release_rx) = oneshot::channel::<()>();
    let asked_tx = Mutex::new(Some(asked_tx));
    let release_rx = Mutex::new(Some(release_rx));
    let request = move |request: ServiceRequest| -> ServiceFuture {
        locked(&log).push(request.clone());
        if request.method != method {
            let listed = json!({ "devices": [own.clone()] });
            return Box::pin(async move { Ok(listed) });
        }
        if let Some(asked) = locked(&asked_tx).take() {
            let _ = asked.send(());
        }
        let release = locked(&release_rx).take();
        Box::pin(async move {
            if let Some(release) = release {
                release.await.expect("the test releases the answer");
            }
            outcome()
        })
    };
    Gated {
        request: Box::new(request),
        seen,
        asked,
        release,
    }
}

fn generated_row(fields: Value) -> Value {
    own_row("omo CLI on box", fields)
}

mod binds_once {
    use super::*;

    #[test]
    fn the_first_refresh_sends_exactly_one_verified_bind_and_the_second_none() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "build-box");

        fixup.run();
        let binds = service.binds();
        assert_eq!(binds.len(), 1);
        assert!(binds[0].verified);
        assert_eq!(binds[0].body["machineDigest"], DIGEST);
        assert_eq!(binds[0].body["issuedAt"], NOW_MS / 1000);

        fixup.run();
        assert_eq!(service.binds().len(), 1);
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn machine_exists_logs_one_line_and_is_remembered() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::MachineExists);
        let fixup = Fixup::new(&service, "build-box");

        fixup.run();
        assert_eq!(service.binds().len(), 1);
        assert_eq!(fixup.lines().len(), 1);
        assert!(
            fixup.lines()[0].starts_with("omo: another OmO device already holds this computer")
        );
        assert!(fixup.renamed().is_empty());
        assert!(service.renames().is_empty());

        fixup.run();
        assert_eq!(service.binds().len(), 1);
        assert_eq!(fixup.lines().len(), 1);
    }

    #[test]
    fn a_malformed_row_of_another_device_does_not_stop_this_devices_bind_and_rename() {
        let service = DeviceService::new("omo CLI on build-box", Some(false), BindAnswer::Bound);
        service.set_others(vec![
            json!({ "id": "device-odd", "name": "" }),
            json!({ "id": "device-partial" }),
            json!("not-a-row"),
        ]);
        let fixup = Fixup::new(&service, "omo CLI on build-box");

        fixup.run();
        assert_eq!(
            service
                .binds()
                .iter()
                .map(|bind| bind.verified)
                .collect::<Vec<_>>(),
            [true]
        );
        assert_eq!(service.renames().len(), 1);
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn a_bound_device_or_a_service_that_does_not_report_binding_is_never_sent_a_bind() {
        for bound in [Some(true), None] {
            let service = DeviceService::new("build-box", bound, BindAnswer::Bound);
            let fixup = Fixup::new(&service, "build-box");
            fixup.run();
            assert!(service.binds().is_empty());
        }
    }

    #[test]
    fn a_machine_without_a_hardware_digest_is_left_unbound_silently() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let mut fixup = Fixup::new(&service, "build-box");
        fixup.machine = machine(None);

        fixup.run();
        assert_eq!(summary(&service.requests()), ["GET /v1/devices"]);
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn the_account_comes_from_the_credential_then_the_owner_record_then_the_token() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let mut fixup = Fixup::new(&service, "build-box");
        fixup.credentials.account_id = None;
        fixup.credentials.grant.owner = Some(CredentialOwner {
            account_id: ACCOUNT_ID.to_owned(),
            device_id: DEVICE_ID.to_owned(),
            family_id: "family-1".to_owned(),
            generation: 1,
            owner_handle: "handle".to_owned(),
        });
        fixup.account_of = Box::new(|_token: String| -> TextFuture {
            Box::pin(async { Err("the owner record already names the account".into()) })
        });
        fixup.run();
        assert_eq!(service.binds().len(), 1);
        assert!(service.binds()[0].verified);
        assert!(fixup.lines().is_empty());

        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let mut fixup = Fixup::new(&service, "build-box");
        fixup.credentials.account_id = None;
        fixup.run();
        assert!(service.binds()[0].verified);
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn a_sign_in_the_service_names_no_account_for_is_logged_and_not_bound() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let mut fixup = Fixup::new(&service, "build-box");
        fixup.credentials.account_id = None;
        fixup.account_of =
            Box::new(|_token: String| -> TextFuture { Box::pin(async { Ok(None) }) });

        fixup.run();
        assert!(service.binds().is_empty());
        assert_eq!(
            fixup.lines(),
            [
                "omo: could not bind this device to this computer (the service named no account for this sign-in); the next sign-in refresh retries."
            ]
        );
    }

    #[test]
    fn a_bind_refused_for_another_reason_is_logged_for_a_retry_and_not_remembered() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Unavailable);
        let fixup = Fixup::new(&service, "build-box");

        fixup.run();
        assert_eq!(fixup.lines().len(), 1);
        assert!(fixup.lines()[0].starts_with("omo: could not bind this device to this computer ("));
        assert!(fixup.lines()[0].ends_with("; the next sign-in refresh retries."));
        assert!(!fixup.refusal_path.exists());

        fixup.run();
        assert_eq!(service.binds().len(), 2);
    }

    #[test]
    fn the_requests_carry_the_sync_contract_headers_and_the_bearer() {
        let service = DeviceService::new("omo CLI on build-box", Some(false), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "omo CLI on build-box");

        fixup.run();
        let requests = service.requests();
        assert_eq!(
            summary(&requests),
            [
                "GET /v1/devices".to_owned(),
                "PUT /v1/devices/current/machine".to_owned(),
                format!("PATCH /v1/devices/{DEVICE_ID}"),
            ]
        );
        for request in &requests {
            assert_eq!(
                header(request, "authorization"),
                Some("Bearer synthetic-access-token")
            );
            assert!(header(request, "omo-contract-version").is_some());
            assert!(header(request, "omo-sync-capabilities").is_some());
            let sends_json = request.method != Method::Get;
            assert_eq!(
                header(request, "content-type"),
                sends_json.then_some("application/json")
            );
        }
        assert_eq!(requests[2].body.as_deref(), Some(r#"{"name":"build-box"}"#));
    }
}

mod the_budget {
    use super::*;

    fn run_until_asked(fixup: &Fixup, request: &RequestFn, asked: oneshot::Receiver<()>) {
        block_on(async {
            futures::join!(fixup.run_with(request), async {
                asked.await.expect("the step under test was reached");
                fixup.signal.cancel();
            });
        });
    }

    #[test]
    fn a_budget_that_ran_out_before_the_fixup_started_sends_nothing() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "build-box");
        fixup.signal.cancel();

        fixup.run();
        assert!(service.requests().is_empty());
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn a_budget_that_runs_out_as_the_device_list_is_answered_sends_nothing_more() {
        let service = DeviceService::new("omo CLI on build-box", Some(false), BindAnswer::Bound);
        let mut fixup = Fixup::new(&service, "omo CLI on build-box");
        let digests = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&digests);
        fixup.machine.digest = Box::new(move || -> TextFuture {
            counted.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Some(DIGEST.to_owned())) })
        });
        let signal = fixup.signal.clone();
        let backing = Arc::clone(&service);
        let request = move |request: ServiceRequest| -> ServiceFuture {
            let answer = backing.handle(&request);
            signal.cancel();
            Box::pin(async move { answer })
        };

        block_on(fixup.run_with(&request));
        assert_eq!(summary(&service.requests()), ["GET /v1/devices"]);
        assert!(service.binds().is_empty() && service.renames().is_empty());
        assert_eq!(digests.load(Ordering::SeqCst), 0);
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn a_budget_that_runs_out_as_the_account_is_read_sends_no_bind() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let mut fixup = Fixup::new(&service, "build-box");
        fixup.credentials.account_id = None;
        let signal = fixup.signal.clone();
        fixup.account_of = Box::new(move |_token: String| -> TextFuture {
            signal.cancel();
            Box::pin(async { Ok(Some(ACCOUNT_ID.to_owned())) })
        });

        fixup.run();
        assert_eq!(summary(&service.requests()), ["GET /v1/devices"]);
        assert!(service.binds().is_empty());
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn a_stalled_device_list_settles_once_the_budget_aborts_and_sends_nothing() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "build-box");
        let (asked_tx, asked) = oneshot::channel::<()>();
        let asked_tx = Mutex::new(Some(asked_tx));
        let signal = fixup.signal.clone();
        let calls = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let stalled = move |_request: ServiceRequest| -> ServiceFuture {
            counted.fetch_add(1, Ordering::SeqCst);
            if let Some(asked) = locked(&asked_tx).take() {
                let _ = asked.send(());
            }
            let signal = signal.clone();
            Box::pin(async move {
                signal.cancelled().await;
                Err::<Value, BoxError>("the request was aborted".into())
            })
        };

        run_until_asked(&fixup, &stalled, asked);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn the_account_read_for_a_sign_in_that_names_no_account_stops_when_the_budget_aborts() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let mut fixup = Fixup::new(&service, "build-box");
        fixup.credentials.account_id = None;
        let (asked_tx, asked) = oneshot::channel::<()>();
        let asked_tx = Mutex::new(Some(asked_tx));
        let signal = fixup.signal.clone();
        fixup.account_of = Box::new(move |_token: String| -> TextFuture {
            if let Some(asked) = locked(&asked_tx).take() {
                let _ = asked.send(());
            }
            let signal = signal.clone();
            Box::pin(async move {
                signal.cancelled().await;
                Err("the account read was aborted".into())
            })
        });
        let request = {
            let service = Arc::clone(&service);
            move |request: ServiceRequest| -> ServiceFuture {
                let service = Arc::clone(&service);
                Box::pin(async move { service.handle(&request) })
            }
        };

        run_until_asked(&fixup, &request, asked);
        assert_eq!(summary(&service.requests()), ["GET /v1/devices"]);
        assert!(service.binds().is_empty());
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn a_machine_digest_that_never_settles_does_not_hold_the_fixup_past_the_budget() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let mut fixup = Fixup::new(&service, "build-box");
        let (asked_tx, asked) = oneshot::channel::<()>();
        let asked_tx = Mutex::new(Some(asked_tx));
        fixup.machine.digest = Box::new(move || -> TextFuture {
            if let Some(asked) = locked(&asked_tx).take() {
                let _ = asked.send(());
            }
            Box::pin(std::future::pending::<Result<Option<String>, BoxError>>())
        });
        let (request, seen) = scripted(own_row("build-box", json!({ "machineBound": false })));

        run_until_asked(&fixup, request.as_ref(), asked);
        assert_eq!(summary(&locked(&seen)), ["GET /v1/devices"]);
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn a_rename_accepted_right_after_the_budget_ran_out_is_not_recorded_and_not_logged() {
        let fixup = Fixup::new(
            &DeviceService::new("unused", None, BindAnswer::Bound),
            "omo CLI on box",
        );
        let Gated {
            request,
            seen,
            asked,
            release,
        } = gated(
            generated_row(json!({ "machineBound": true })),
            Method::Patch,
            || Ok(Value::Null),
        );

        block_on(async {
            futures::join!(fixup.run_with(request.as_ref()), async {
                asked.await.expect("the rename was sent");
                fixup.signal.cancel();
                release.send(()).expect("the rename is still awaited");
            });
        });
        assert_eq!(
            summary(&locked(&seen)),
            [
                "GET /v1/devices".to_owned(),
                format!("PATCH /v1/devices/{DEVICE_ID}")
            ]
        );
        assert!(fixup.renamed().is_empty());
        assert!(fixup.lines().is_empty());
    }

    #[test]
    fn a_machine_exists_refusal_landing_right_after_the_budget_ran_out_is_neither_remembered_nor_logged()
     {
        let fixup = Fixup::new(
            &DeviceService::new("unused", None, BindAnswer::Bound),
            "omo CLI on box",
        );
        let Gated {
            request,
            seen,
            asked,
            release,
        } = gated(
            own_row("build-box", json!({ "machineBound": false })),
            Method::Put,
            || Err(refusal("machine_exists", 409)),
        );

        block_on(async {
            futures::join!(fixup.run_with(request.as_ref()), async {
                asked.await.expect("the bind was sent");
                fixup.signal.cancel();
                release.send(()).expect("the bind is still awaited");
            });
        });
        assert_eq!(
            summary(&locked(&seen)),
            ["GET /v1/devices", "PUT /v1/devices/current/machine"]
        );
        assert!(!fixup.refusal_path.exists());
        assert!(fixup.lines().is_empty());
    }
}

mod renames_once {
    use super::*;

    #[test]
    fn a_generated_label_becomes_the_machine_name_and_the_stored_credential_follows() {
        for label in ["omo CLI on build-box.local", "OmO Desktop on build-box"] {
            let service = DeviceService::new(label, Some(true), BindAnswer::Bound);
            let fixup = Fixup::new(&service, label);

            fixup.run();
            assert_eq!(
                service.renames(),
                [(
                    format!("/v1/devices/{DEVICE_ID}"),
                    json!({ "name": "build-box" })
                )]
            );
            assert_eq!(fixup.renamed(), ["build-box"]);

            fixup.run();
            assert_eq!(service.renames().len(), 1);
        }
    }

    #[test]
    fn a_name_the_person_chose_is_never_renamed() {
        for chosen in ["My OmO Desktop", "Work laptop"] {
            let service = DeviceService::new(chosen, Some(true), BindAnswer::Bound);
            let fixup = Fixup::new(&service, chosen);

            fixup.run();
            fixup.run();
            assert!(service.renames().is_empty());
            assert!(fixup.renamed().is_empty());
        }
    }

    #[test]
    fn a_label_the_person_renamed_on_the_devices_page_is_kept_even_when_the_stored_copy_is_generated()
     {
        let service = DeviceService::new("Work laptop", Some(true), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "omo CLI on build-box");

        fixup.run();
        assert!(service.renames().is_empty());
    }

    #[test]
    fn a_rename_the_service_refuses_is_logged_and_not_recorded() {
        let fixup = Fixup::new(
            &DeviceService::new("unused", None, BindAnswer::Bound),
            "omo CLI on box",
        );
        let listed = json!({ "devices": [generated_row(json!({ "machineBound": true }))] });
        let request = move |request: ServiceRequest| -> ServiceFuture {
            if request.method == Method::Get {
                let listed = listed.clone();
                Box::pin(async move { Ok(listed) })
            } else {
                Box::pin(async { Err(refusal("unavailable", 503)) })
            }
        };

        block_on(fixup.run_with(&request));
        assert!(fixup.renamed().is_empty());
        assert_eq!(fixup.lines().len(), 1);
        assert!(
            fixup.lines()[0]
                .starts_with("omo: could not rename this device to this computer's name (")
        );
    }

    #[test]
    fn the_rename_path_percent_encodes_the_device_id() {
        let id = "dev/ice 1";
        let mut fixup = Fixup::new(
            &DeviceService::new("unused", None, BindAnswer::Bound),
            "omo CLI on box",
        );
        fixup.credentials.grant.device.id = id.to_owned();
        let (request, seen) = scripted(json!({
            "id": id,
            "name": "omo CLI on box",
            "current": true,
            "revokedAt": null,
            "machineBound": true,
        }));

        block_on(fixup.run_with(request.as_ref()));
        assert_eq!(
            summary(&locked(&seen)),
            ["GET /v1/devices", "PATCH /v1/devices/dev%2Fice%201"]
        );
    }
}

mod reads_the_list {
    use super::*;

    #[test]
    fn an_unreadable_row_of_this_device_is_logged_and_nothing_is_sent() {
        let service = DeviceService::new("", Some(false), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "omo CLI on build-box");

        fixup.run();
        assert_eq!(summary(&service.requests()), ["GET /v1/devices"]);
        assert_eq!(fixup.lines().len(), 1);
        assert!(fixup.lines()[0].contains("this device's entry in the account's device list"));
    }

    #[test]
    fn a_row_that_breaks_the_schema_is_unreadable_and_never_guessed_at() {
        let rows = [
            json!({ "id": DEVICE_ID, "name": "box", "current": null, "revokedAt": null }),
            json!({
                "id": DEVICE_ID,
                "name": "box",
                "current": true,
                "revokedAt": null,
                "machineBound": null,
            }),
            json!({ "id": DEVICE_ID, "name": "box", "current": true }),
            json!({ "id": DEVICE_ID, "name": "box", "current": true, "revokedAt": 7 }),
        ];
        for row in rows {
            let service = DeviceService::new("unused", None, BindAnswer::Bound);
            let fixup = Fixup::new(&service, "omo CLI on box");
            let (request, seen) = scripted(row);

            block_on(fixup.run_with(request.as_ref()));
            assert_eq!(summary(&locked(&seen)), ["GET /v1/devices"]);
            assert_eq!(fixup.lines().len(), 1);
            assert!(fixup.lines()[0].contains("this device's entry in the account's device list"));
        }
    }

    #[test]
    fn a_list_the_service_could_not_answer_is_logged() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "build-box");
        let failing = |_request: ServiceRequest| -> ServiceFuture {
            Box::pin(async { Err(refusal("unavailable", 503)) })
        };

        block_on(fixup.run_with(&failing));
        assert_eq!(fixup.lines().len(), 1);
        assert!(fixup.lines()[0].starts_with(
            "omo: could not read this device's registration after a sign-in refresh ("
        ));
    }

    #[test]
    fn a_reply_that_is_not_a_device_list_is_logged() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "build-box");
        let empty =
            |_request: ServiceRequest| -> ServiceFuture { Box::pin(async { Ok(Value::Null) }) };

        block_on(fixup.run_with(&empty));
        assert_eq!(
            fixup.lines(),
            ["omo: the account's device list could not be read after a sign-in refresh."]
        );
    }

    #[test]
    fn a_revoked_device_or_one_the_service_says_is_not_current_is_left_alone() {
        let revoked = json!({ "revokedAt": "2030-01-01T00:00:00Z", "machineBound": false });
        let not_current = json!({ "current": false, "machineBound": false });
        for fields in [revoked, not_current] {
            let service = DeviceService::new("unused", None, BindAnswer::Bound);
            let fixup = Fixup::new(&service, "omo CLI on box");
            let (request, seen) = scripted(generated_row(fields));

            block_on(fixup.run_with(request.as_ref()));
            assert_eq!(summary(&locked(&seen)), ["GET /v1/devices"]);
            assert!(fixup.lines().is_empty());
        }
    }
}

mod the_future {
    use super::*;

    #[test]
    fn the_fixup_future_can_be_handed_to_another_thread() {
        fn assert_send<T: Send>(_: &T) {}
        let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
        let fixup = Fixup::new(&service, "build-box");
        let request =
            |_request: ServiceRequest| -> ServiceFuture { Box::pin(async { Ok(Value::Null) }) };

        assert_send(&fixup.run_with(&request));
    }
}

mod remembers_a_refusal {
    use super::*;

    fn refused(service: &Arc<DeviceService>) -> Fixup {
        let fixup = Fixup::new(service, "build-box");
        fixup.run();
        assert_eq!(service.binds().len(), 1);
        fixup
    }

    #[test]
    fn the_refusal_holds_for_seven_days_and_then_the_bind_is_asked_again() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::MachineExists);
        let mut fixup = refused(&service);

        fixup.now_ms = NOW_MS + 7 * DAY_MS - 1;
        fixup.run();
        assert_eq!(service.binds().len(), 1);

        fixup.now_ms = NOW_MS + 7 * DAY_MS;
        fixup.run();
        assert_eq!(service.binds().len(), 2);
        assert_eq!(fixup.lines().len(), 2);
    }

    #[test]
    fn a_refusal_for_another_digest_does_not_hold_the_bind_back() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::MachineExists);
        let mut fixup = refused(&service);

        fixup.machine = machine(Some(OTHER_DIGEST));
        fixup.run();
        assert_eq!(service.binds().len(), 2);
    }

    #[test]
    fn a_budget_that_runs_out_as_the_digest_is_read_sends_no_bind() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::MachineExists);
        let mut fixup = refused(&service);
        let signal = fixup.signal.clone();
        fixup.machine.digest = Box::new(move || -> TextFuture {
            signal.cancel();
            Box::pin(async { Ok(Some(DIGEST.to_owned())) })
        });

        fixup.now_ms = NOW_MS + 7 * DAY_MS;
        fixup.run();
        assert_eq!(service.binds().len(), 1);
    }

    #[test]
    fn a_note_that_cannot_be_staged_is_logged_and_never_written() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::MachineExists);
        let fixup = Fixup::new(&service, "build-box");
        fs::create_dir_all(fixup.refusal_path.parent().expect("a directory"))
            .expect("the directory");
        fs::create_dir(staging_path(&fixup.refusal_path)).expect("an obstacle");

        fixup.run();
        assert_eq!(fixup.lines().len(), 2);
        assert!(fixup.lines()[1].starts_with("omo: could not remember that refusal ("));
        assert!(!fixup.refusal_path.exists());
    }

    #[test]
    fn a_note_that_is_not_a_refusal_note_holds_nothing_back() {
        for note in ["{not json", r#"{"key":5,"at":"yesterday"}"#, r#"{"at":1}"#] {
            let service = DeviceService::new("build-box", Some(false), BindAnswer::Bound);
            let fixup = Fixup::new(&service, "build-box");
            fs::create_dir_all(fixup.refusal_path.parent().expect("a directory"))
                .expect("the directory");
            fs::write(&fixup.refusal_path, note).expect("the note");

            fixup.run();
            assert_eq!(service.binds().len(), 1, "{note}");
        }
    }

    #[test]
    fn the_note_holds_a_hash_and_is_private() {
        let service = DeviceService::new("build-box", Some(false), BindAnswer::MachineExists);
        let fixup = refused(&service);

        let text = fs::read_to_string(&fixup.refusal_path).expect("the note");
        assert!(!text.contains(DIGEST) && !text.contains(DEVICE_ID));
        let note: Value = serde_json::from_str(&text).expect("a JSON note");
        assert_eq!(note.as_object().map(|fields| fields.len()), Some(2));
        assert_eq!(note["at"], NOW_MS);
        let key = note["key"].as_str().expect("a key");
        assert!(key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode =
                |path: &Path| fs::metadata(path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode(&fixup.refusal_path), 0o600);
            assert_eq!(
                mode(fixup.refusal_path.parent().expect("a directory")),
                0o700
            );
        }
    }

    #[test]
    fn the_note_sits_beside_the_signed_out_marker() {
        let path = machine_refusal_path("/home/user", "abc");
        assert!(path.starts_with("/home/user"));
        assert!(path.ends_with(Path::new(".omo/account-state/abc.machine-exists.json")));
    }
}
