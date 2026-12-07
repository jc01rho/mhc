//! Port of `packages/omo-native/account-devices.ts`: `mhc account devices` lists the account's live
//! devices, and `mhc account devices revoke <id>` signs out another device of the same account over
//! the account API's owner-scoped `DELETE /v1/devices/:id` (#13189).
//!
//! A dead device (state lost, keychain wiped, an old registration of a computer that signed in
//! again) leaves the account this way: it cannot sign itself out. Nothing here picks a device by
//! name or guesses which one is dead, because the id is the caller's explicit choice, read from the
//! list. This device ends its own sign-in with `mhc logout` or `mhc account forget`.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use memory_core::sync::contract_version::sync_request_headers;
use serde_json::{Map, Value, json};

use crate::account_cli::{AccessToken, AccountCommandDependencies, access_token, session_failure};
use crate::account_store::{AccountExit, AccountStoreError, BoxFuture, Credentials};

pub const DEVICES_USAGE: &str = "omo account devices: use devices or devices revoke <id>";

const FAILED_REQUEST: &str = "omo account devices: the request failed";
const UNEXPECTED_LIST: &str = "omo account devices: the service returned an unexpected device list";
/// One account API request gives up after this long, as upstream's `AbortSignal.timeout(30_000)`.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// One account API request: the bearer token rides along as `syncRequestHeaders` sends it. `Debug` is
/// hand-written below so a token can never reach a log line or an assert message.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountRequest {
    pub method: &'static str,
    pub path: String,
    pub access_token: String,
}

impl std::fmt::Debug for AccountRequest {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("AccountRequest")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("access_token", &"<redacted>")
            .finish()
    }
}

/// `(request)` -> the response status and its JSON body (`null` when the answer carried none). A
/// transport failure is the service not being reached at all; every HTTP status is an answer.
pub type AccountRequestFn =
    Arc<dyn Fn(AccountRequest) -> BoxFuture<'static, Result<(u16, Value), String>> + Send + Sync>;

/// The account API over HTTPS: redirects refused (the bearer token must not follow one), a 30 s
/// bound per request, and no I/O at all in a local-only process. The client is built once per
/// helper, so one `devices revoke` (GET, DELETE, GET) reuses its pool and TLS session.
pub fn reqwest_account_request(api: impl Into<String>) -> AccountRequestFn {
    let api = api.into().trim_end_matches('/').to_owned();
    // Built once on the first request and shared by every later one, so one `devices revoke`
    // (GET, DELETE, GET) reuses one pool and TLS session. `reqwest::Error` is not `Clone`, so the
    // build's outcome is held instead of rebuilt per call.
    let client: Arc<OnceLock<Result<reqwest::Client, String>>> = Arc::new(OnceLock::new());
    Arc::new(move |request| {
        let api = api.clone();
        let client = Arc::clone(&client);
        Box::pin(async move {
            maho_service_endpoints::refuse_if_local_only(
                "omo-native/account-devices.ts accountRequest",
            )
            .map_err(|error| error.to_string())?;
            let client = client.get_or_init(|| {
                reqwest::Client::builder()
                    .redirect(reqwest::redirect::Policy::none())
                    .https_only(true)
                    .timeout(REQUEST_TIMEOUT)
                    .build()
                    .map_err(|error| error.to_string())
            });
            let client = client.as_ref().map_err(|error| error.clone())?;
            let method = reqwest::Method::from_bytes(request.method.as_bytes())
                .map_err(|error| error.to_string())?;
            let mut builder = client.request(method, format!("{api}{}", request.path));
            for (name, value) in sync_request_headers(&request.access_token) {
                builder = builder.header(name, value);
            }
            let response = builder.send().await.map_err(|error| error.to_string())?;
            let status = response.status().as_u16();
            if status == 204 {
                return Ok((status, Value::Null));
            }
            let body = response.text().await.map_err(|error| error.to_string())?;
            Ok((status, serde_json::from_str(&body).unwrap_or(Value::Null)))
        })
    })
}

/// A value a caller handed us, made safe for a terminal: the `DISPLAY_UNSAFE` contract every other
/// line out of this crate keeps.
fn display_safe(value: &str) -> String {
    crate::render::escape_for_display(value)
}

/// `encodeURIComponent`: everything but the unreserved set is percent-encoded, so a device id
/// carrying `/` or `?` can never address another route.
fn encode_uri_component(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

/// One `GET /v1/devices` row, as upstream's `listedSchema` parses it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ListedDevice {
    id: String,
    name: String,
    kind: Option<String>,
    platform: Option<String>,
    created_at: Option<String>,
    last_seen_at: Option<String>,
    machine_bound: Option<bool>,
    current: Option<bool>,
    revoked_at: Option<String>,
}

fn unexpected() -> DevicesFailure {
    DevicesFailure::Message(UNEXPECTED_LIST.to_owned())
}

fn nonempty(object: &Map<String, Value>, field: &str) -> Result<String, DevicesFailure> {
    object
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .ok_or_else(unexpected)
}

/// An optional string field: `z.string().optional()` in upstream, where an empty string is a value
/// zod accepts but a device row should never carry. It reads as absent, so one malformed label never
/// costs the whole list — `devices revoke` lists first, so a strict field would break both verbs.
fn optional_nonempty(
    object: &Map<String, Value>,
    field: &str,
) -> Result<Option<String>, DevicesFailure> {
    match object.get(field) {
        None => Ok(None),
        Some(value) => value
            .as_str()
            .map(|text| Some(text.to_owned()).filter(|text| !text.is_empty()))
            .ok_or_else(unexpected),
    }
}

fn optional_bool(object: &Map<String, Value>, field: &str) -> Result<Option<bool>, DevicesFailure> {
    match object.get(field) {
        None => Ok(None),
        Some(value) => value.as_bool().map(Some).ok_or_else(unexpected),
    }
}

impl ListedDevice {
    fn parse(row: &Value) -> Result<Self, DevicesFailure> {
        let object = row.as_object().ok_or_else(unexpected)?;
        // `revokedAt` is required but nullable: a row that omits it is not this schema.
        let revoked_at = match object.get("revokedAt") {
            Some(Value::Null) => None,
            Some(Value::String(text)) if !text.is_empty() => Some(text.clone()),
            _ => return Err(unexpected()),
        };
        Ok(Self {
            id: nonempty(object, "id")?,
            name: nonempty(object, "name")?,
            kind: optional_nonempty(object, "kind")?,
            platform: optional_nonempty(object, "platform")?,
            created_at: optional_nonempty(object, "createdAt")?,
            last_seen_at: optional_nonempty(object, "lastSeenAt")?,
            machine_bound: optional_bool(object, "machineBound")?,
            current: optional_bool(object, "current")?,
            revoked_at,
        })
    }

    /// The `view` mapping: optional fields stay absent, `current` defaults to false.
    fn view(&self) -> Value {
        let mut view = Map::new();
        view.insert("id".into(), Value::String(self.id.clone()));
        view.insert("name".into(), Value::String(self.name.clone()));
        for (field, value) in [
            ("kind", &self.kind),
            ("platform", &self.platform),
            ("createdAt", &self.created_at),
            ("lastSeenAt", &self.last_seen_at),
        ] {
            if let Some(value) = value {
                view.insert(field.into(), Value::String(value.clone()));
            }
        }
        if let Some(machine_bound) = self.machine_bound {
            view.insert("machineBound".into(), Value::Bool(machine_bound));
        }
        view.insert("current".into(), Value::Bool(self.current == Some(true)));
        Value::Object(view)
    }
}

/// Why a devices verb stopped: the storage failure keeps its own outcome, the session outcomes
/// answer their own lines, and a message runs the shared `sessionFailure`.
enum DevicesFailure {
    Store(AccountStoreError),
    Ended(String),
    Uncertain(String),
    Message(String),
}

impl From<AccountStoreError> for DevicesFailure {
    fn from(error: AccountStoreError) -> Self {
        Self::Store(error)
    }
}

/// Upstream `session.accessToken()`: the stored credential when its token is still fresh, else the
/// one a refresh left behind.
async fn access(deps: &AccountCommandDependencies) -> Result<Credentials, DevicesFailure> {
    match access_token(deps).await? {
        AccessToken::Token(current) => Ok(*current),
        // A sign-in another process ended reads as signed out once `sessionFailure` re-reads the store.
        AccessToken::SignedOut => Err(DevicesFailure::Message("Not signed in.".to_owned())),
        AccessToken::Ended(code) => Err(DevicesFailure::Ended(code)),
        AccessToken::Uncertain(deadline) => Err(DevicesFailure::Uncertain(deadline)),
        AccessToken::Failure => Err(DevicesFailure::Message(FAILED_REQUEST.to_owned())),
    }
}

fn refusal(what: &str, status: u16, body: &Value) -> String {
    match body["error"]["code"].as_str() {
        Some(code) => format!("omo account devices: {what} was refused ({code}, {status})"),
        None => format!("omo account devices: {what} was refused ({status})"),
    }
}

/// `GET /v1/devices` mapped to the rows the account still lists as signed in. Upstream sends no
/// cursor or limit either: the route answers the account's whole device list, so a truncated list
/// is not a shape this verb has to follow.
async fn live_devices(
    deps: &AccountCommandDependencies,
) -> Result<Vec<ListedDevice>, DevicesFailure> {
    let current = access(deps).await?;
    let (status, body) = (deps.account_request)(AccountRequest {
        method: "GET",
        path: "/v1/devices".into(),
        access_token: current.access_token,
    })
    .await
    .map_err(DevicesFailure::Message)?;
    if !(200..300).contains(&status) {
        return Err(DevicesFailure::Message(refusal(
            "the device list",
            status,
            &body,
        )));
    }
    let rows = body
        .get("devices")
        .and_then(Value::as_array)
        .ok_or_else(unexpected)?;
    let mut live = Vec::new();
    for row in rows {
        let device = ListedDevice::parse(row)?;
        if device.revoked_at.is_none() {
            live.push(device);
        }
    }
    Ok(live)
}

async fn revoke(deps: &AccountCommandDependencies, id: &str) -> Result<i32, DevicesFailure> {
    let shown = display_safe(id);
    let before = live_devices(deps).await?;
    let Some(target) = before.into_iter().find(|device| device.id == id) else {
        (deps.error)(&format!(
            "omo account devices revoke: no live device {shown} on this account (run omo account devices)"
        ));
        return Ok(deps.reply(
            &json!({ "revoked": false, "error": "not_found" }),
            AccountExit::Failed,
        ));
    };
    // The stored credential decides too: a service that omits or misreports `current` never gets
    // this device revoked.
    let this_device = if target.current == Some(true) {
        true
    } else {
        deps.store
            .read()
            .await?
            .is_some_and(|stored| stored.device.id == target.id)
    };
    if this_device {
        (deps.error)(
            "omo account devices revoke: that is this device; sign it out with omo logout",
        );
        return Ok(deps.reply(
            &json!({ "revoked": false, "error": "this_device", "device": target.view() }),
            AccountExit::Invalid,
        ));
    }
    let current = access(deps).await?;
    let (status, body) = (deps.account_request)(AccountRequest {
        method: "DELETE",
        path: format!("/v1/devices/{}", encode_uri_component(id)),
        access_token: current.access_token,
    })
    .await
    .map_err(DevicesFailure::Message)?;
    // Another caller revoked it between the list and the delete: the account answers 404 for a
    // device it no longer has.
    if !(200..300).contains(&status) && status != 404 {
        return Err(DevicesFailure::Message(refusal(
            "the revoke",
            status,
            &body,
        )));
    }
    // Read back: the revoke counts only once the account no longer lists the device as live.
    if live_devices(deps)
        .await?
        .iter()
        .any(|device| device.id == id)
    {
        (deps.error)(&format!(
            "omo account devices revoke: {shown} is still listed as live after the revoke"
        ));
        return Ok(deps.reply(
            &json!({ "revoked": false, "error": "still_live", "device": target.view() }),
            AccountExit::Failed,
        ));
    }
    Ok(deps.reply(
        &json!({ "revoked": true, "device": target.view() }),
        AccountExit::Ok,
    ))
}

pub async fn run_devices_verb(
    deps: &AccountCommandDependencies,
    flags: &[String],
) -> Result<i32, AccountStoreError> {
    let action = flags.first().map(String::as_str);
    let id = flags.get(1).map(String::as_str);
    if !flags.is_empty()
        && (action != Some("revoke")
            || id.is_none()
            || id.is_some_and(|id| id.is_empty() || id.starts_with("--"))
            || flags.len() > 2)
    {
        (deps.error)(DEVICES_USAGE);
        return Ok(AccountExit::Invalid.code());
    }
    let outcome = match id {
        None => live_devices(deps).await.map(|devices| {
            let views: Vec<Value> = devices.iter().map(ListedDevice::view).collect();
            deps.reply(&json!({ "devices": views }), AccountExit::Ok)
        }),
        Some(id) => revoke(deps, id).await,
    };
    match outcome {
        Ok(code) => Ok(code),
        Err(DevicesFailure::Store(error)) => Err(error),
        Err(DevicesFailure::Ended(code)) => {
            Ok(deps.reply(&json!({ "ended": { "code": code } }), AccountExit::Ended))
        }
        Err(DevicesFailure::Uncertain(deadline)) => Ok(deps.reply(
            &json!({ "uncertain": { "deadline": deadline } }),
            AccountExit::Uncertain,
        )),
        Err(DevicesFailure::Message(message)) => session_failure(deps, &message).await,
    }
}
