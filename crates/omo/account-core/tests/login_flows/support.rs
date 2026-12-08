//! The TS `test-support.ts` for the sign-in flows: synthetic grants and refusals, an injected clock, and a
//! `LoginSession` that talks to the fake accounts API over a real socket. The credential store, lock and refresh
//! belong to the session slice, so `save` only records what the flow stored.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use account_core::device_flow::{DeviceLoginOptions, DeviceLoginResult, DisplayCode, login_device};
use account_core::login_session::{
    AbortSignal, ApiCall, ChooseDevice, DeviceChoice, LoginError, LoginSession,
};
use account_core::protocol::{
    ApiRefusal, Credentials, Limit, MachineDevice, Platform, RefusalContext, ReplaceMismatch,
    RequestFailure, ServiceResource, SignInError, WireRefusal,
};
use futures::FutureExt;
use futures::executor::block_on;
use futures::future::{BoxFuture, ready};
use serde_json::{Value, json};
use url::form_urlencoded;

use crate::http::{self, FakeApi, Response};

pub fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn grant() -> Value {
    json!({
        "accessToken": "synthetic-access-token",
        "accessTokenExpiresAt": "2099-01-01T00:00:00.000Z",
        "refreshToken": "synthetic-refresh-token",
        "offlineGrant": "synthetic-offline-grant",
        "device": { "id": "device-1", "name": "Test CLI" },
    })
}

pub fn grant_replacing(device_id: &str) -> Value {
    let mut value = grant();
    value["replacedDeviceId"] = json!(device_id);
    value
}

pub fn minted() -> Value {
    json!({
        "deviceCode": format!("dc.{}", "a".repeat(43)),
        "userCode": "BCDF-GHJK",
        "matchingCode": "482 913",
        "verificationUri": "https://signin.omo.dev/device?code=BCDF-GHJK",
        "expiresAt": "2030-01-01T00:05:00.000Z",
        "intervalSeconds": 5,
    })
}

pub fn minted_with(key: &str, value: Value) -> Value {
    let mut minted = minted();
    minted[key] = value;
    minted
}

pub fn limit_detail() -> Value {
    json!({
        "reason": "device_limit",
        "managementToken": "synthetic-management",
        "used": 2,
        "limit": 2,
    })
}

pub fn earlier_json() -> Value {
    json!({ "deviceId": "dev-earlier", "deviceName": "Old Laptop" })
}

pub fn earlier() -> MachineDevice {
    MachineDevice {
        device_id: Some("dev-earlier".to_string()),
        device_name: Some("Old Laptop".to_string()),
    }
}

pub fn refusal(code: &str, detail: Option<Value>, status: u16) -> Response {
    let mut error = json!({
        "code": code,
        "message": "synthetic refusal",
        "retryable": false,
        "requestId": "test",
    });
    if let Some(detail) = detail {
        error["detail"] = detail;
    }
    Response::json(status, &json!({ "error": error }))
}

/// The TS `clock()`: a time that only the injected sleep moves, and the delays it was asked for.
pub struct Clock {
    current: AtomicI64,
    delays: Mutex<Vec<u64>>,
}

impl Clock {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            current: AtomicI64::new(1_893_456_000_000),
            delays: Mutex::new(Vec::new()),
        })
    }

    pub fn now(&self) -> i64 {
        self.current.load(Ordering::SeqCst)
    }

    pub fn sleep(&self, ms: u64) -> BoxFuture<'static, Result<(), LoginError>> {
        locked(&self.delays).push(ms);
        self.current
            .fetch_add(i64::try_from(ms).unwrap_or(i64::MAX), Ordering::SeqCst);
        ready(Ok::<(), LoginError>(())).boxed()
    }

    pub fn delays(&self) -> Vec<u64> {
        locked(&self.delays).clone()
    }
}

pub fn declining() -> ChooseDevice {
    Arc::new(|_: &[DeviceChoice]| ready(Ok::<Option<String>, LoginError>(None)).boxed())
}

/// A chooser that records every list it is offered and answers `chosen`.
pub fn choosing(chosen: Option<&str>, offers: &Arc<Mutex<Vec<Vec<DeviceChoice>>>>) -> ChooseDevice {
    let (chosen, offers) = (chosen.map(str::to_string), Arc::clone(offers));
    Arc::new(move |devices: &[DeviceChoice]| {
        locked(&offers).push(devices.to_vec());
        ready(Ok::<Option<String>, LoginError>(chosen.clone())).boxed()
    })
}

pub fn device_options(clock: &Arc<Clock>) -> DeviceLoginOptions {
    let (reading, sleeping) = (Arc::clone(clock), Arc::clone(clock));
    DeviceLoginOptions {
        name: "Test".to_string(),
        platform: Platform::Linux,
        show: Arc::new(|_: &DisplayCode| {}),
        choose_device: declining(),
        replace_device: None,
        replacing: None,
        machine_digest: None,
        now: Some(Arc::new(move || reading.now())),
        sleep: Some(Arc::new(move |ms: u64| sleeping.sleep(ms))),
    }
}

pub struct TestSession {
    address: String,
    signal: Option<AbortSignal>,
    saved: Mutex<Vec<Credentials>>,
}

impl TestSession {
    pub fn new(api: &FakeApi) -> Self {
        Self {
            address: api.address(),
            signal: None,
            saved: Mutex::new(Vec::new()),
        }
    }

    pub fn with_signal(api: &FakeApi, signal: AbortSignal) -> Self {
        Self {
            signal: Some(signal),
            ..Self::new(api)
        }
    }

    pub fn saved(&self) -> Vec<Credentials> {
        locked(&self.saved).clone()
    }

    fn send(
        &self,
        path: &str,
        method: &str,
        body: Option<&str>,
        extra: &[(&str, &str)],
    ) -> Result<Value, LoginError> {
        let mut headers = extra.to_vec();
        if body.is_some() {
            headers.push(("content-type", "application/json"));
        }
        let reply = http::call(&self.address, method, path, &headers, body).map_err(|_| {
            Box::new(RequestFailure {
                not_sent: true,
                response_status: None,
            }) as LoginError
        })?;
        if reply.status == 204 {
            return Ok(Value::Null);
        }
        let Some(parsed) = reply.json() else {
            return Err(Box::new(RequestFailure {
                not_sent: false,
                response_status: Some(reply.status),
            }));
        };
        if (200..300).contains(&reply.status) {
            return Ok(parsed);
        }
        Err(refusal_of(
            path,
            reply.status,
            reply.header("retry-after"),
            &parsed,
        ))
    }

    fn send_call(&self, path: &str, call: &ApiCall) -> Result<Value, LoginError> {
        match call {
            ApiCall::Get => self.send(path, "GET", None, &[]),
            ApiCall::Post(request) => self.send(path, "POST", Some(&request.body), &[]),
        }
    }
}

fn invalid_error_response() -> LoginError {
    Box::new(SignInError::new(
        "The service returned an invalid error response.",
        false,
    ))
}

/// `requestApi`'s mapping of a refused reply to a typed `ApiRefusal`.
fn refusal_of(path: &str, status: u16, retry_after: Option<&str>, body: &Value) -> LoginError {
    let Some(error) = body.get("error") else {
        return invalid_error_response();
    };
    let Some(code) = error
        .get("code")
        .and_then(Value::as_str)
        .filter(|code| !code.is_empty())
    else {
        return invalid_error_response();
    };
    let detail = error.get("detail").cloned();
    let limit = detail
        .clone()
        .filter(|_| code == "entitlement_required")
        .and_then(|detail| serde_json::from_value::<Limit>(detail).ok())
        .filter(|limit| limit.validate().is_ok());
    let machine_device = detail
        .clone()
        .filter(|_| code == "machine_exists")
        .and_then(|detail| serde_json::from_value::<MachineDevice>(detail).ok());
    let replace_mismatch = code == "invalid_grant"
        && detail
            .clone()
            .and_then(|detail| serde_json::from_value::<ReplaceMismatch>(detail).ok())
            .is_some_and(|mismatch| mismatch.reason == "replace_mismatch");
    let resource = if path == "/v1/me" {
        Some(ServiceResource::Account)
    } else if path.starts_with("/v1/devices") {
        Some(ServiceResource::Device)
    } else {
        None
    };
    Box::new(ApiRefusal::new(
        code,
        status,
        limit,
        retry_after.map(str::to_string),
        RefusalContext {
            machine_device,
            replace_mismatch: Some(replace_mismatch),
            resource,
            wire: Some(WireRefusal {
                code: code.to_string(),
                detail,
            }),
        },
    ))
}

fn live_devices(listed: &Value) -> Result<Vec<DeviceChoice>, LoginError> {
    let rows = listed
        .get("devices")
        .and_then(Value::as_array)
        .ok_or_else(invalid_error_response)?;
    let mut devices = Vec::new();
    for row in rows {
        let (Some(id), Some(name)) = (
            row.get("id").and_then(Value::as_str),
            row.get("name").and_then(Value::as_str),
        ) else {
            return Err(invalid_error_response());
        };
        if row.get("revokedAt").is_none_or(Value::is_null) {
            devices.push(DeviceChoice {
                id: id.to_string(),
                name: name.to_string(),
                revoked_at: None,
            });
        }
    }
    Ok(devices)
}

impl LoginSession for TestSession {
    async fn ready(&self) -> Result<(), LoginError> {
        Ok(())
    }

    fn signal(&self) -> Option<AbortSignal> {
        self.signal.clone()
    }

    async fn request(&self, path: &str, call: &ApiCall) -> Result<Value, LoginError> {
        if let Some(signal) = &self.signal {
            signal.throw_if_aborted()?;
        }
        self.send_call(path, call)
    }

    async fn exchange(&self, path: &str, call: &ApiCall) -> Result<Value, LoginError> {
        self.send_call(path, call)
    }

    async fn save(&self, credentials: &Credentials) -> Result<(), LoginError> {
        locked(&self.saved).push(credentials.clone());
        Ok(())
    }

    async fn remove_for_limit(
        &self,
        refusal: &ApiRefusal,
        choose: &ChooseDevice,
    ) -> Result<bool, LoginError> {
        let Some(limit) = &refusal.detail else {
            return Err(Box::new(refusal.clone()));
        };
        let bearer = format!("Bearer {}", limit.management_token);
        let headers = [("authorization", bearer.as_str())];
        let listed = self.send("/v1/devices", "GET", None, &headers)?;
        let devices = live_devices(&listed)?;
        let Some(chosen) = choose(&devices).await? else {
            return Ok(false);
        };
        if !devices.iter().any(|device| device.id == chosen) {
            return Err(Box::new(SignInError::new(
                "No matching device was selected.",
                false,
            )));
        }
        let target = format!(
            "/v1/devices/{}",
            form_urlencoded::byte_serialize(chosen.as_bytes()).collect::<String>()
        );
        self.send(&target, "DELETE", None, &headers)?;
        Ok(true)
    }
}

pub fn run_device(
    api: &FakeApi,
    options: &DeviceLoginOptions,
) -> (Result<DeviceLoginResult, LoginError>, TestSession) {
    let session = TestSession::new(api);
    let result = block_on(login_device(&session, options));
    (result, session)
}
