//! omo `packages/account-core/src/owed-revoke.ts` (#12281): `omo logout` discards the device's
//! keys on every path, but a revoke the service did not confirm (offline, 5xx, an uncertain
//! refresh) leaves the service device live, so the service never asks the account's members to
//! rotate its sync principal out of the keyring. That revoke is owed. A non-secret file beside
//! the signed-out marker lists each owed device; a later sign-in on this computer revokes it with
//! its own bearer. While the service holds this computer to one device (machine identity) that
//! sign-in is refused until the device is removed on the Devices page, so the logout advice stays
//! the Devices page and the sign-in only settles what is left.
//!
//! The clock is `now_ms`, never read here. The owe's age and its stamp both come from it.

use std::collections::HashSet;
use std::error::Error;
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, SecondsFormat, Utc};
use memory_core::sync::contract_version::sync_request_headers;
use serde::Serialize;
use serde_json::Value;

use crate::device_name::device_platform;
use crate::machine_reconcile::{
    BoxError, Method, ServiceFuture, ServiceRequest, UnitFuture, create_private_dir,
    discard_staging, encode_uri_component, staging_path, write_private_file,
};
use crate::protocol::{ApiRefusal, Credentials, RequestFailure, SignInError};

/// Each unconfirmed logout adds one; the oldest go first past this, so the file stays bounded.
const MAX_OWED: usize = 20;

/// An owe that names no account and that no sign-in here lists is given up after this, and the
/// user is told.
const OWED_LIFETIME_MS: i64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct OwedRevoke {
    device: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    account: Option<String>,
    at: String,
}

#[derive(Serialize)]
struct OwedFile<'a> {
    owed: &'a [OwedRevoke],
}

pub fn owed_revoke_path(home: &str, credential: &str) -> PathBuf {
    Path::new(home)
        .join(".omo")
        .join("account-state")
        .join(format!("{credential}.revoke-owed.json"))
}

/// A sign-in's account: the owner record a grant carries, then the account `omo sync` stamped.
pub fn account_of_credentials(credentials: &Credentials) -> Option<String> {
    credentials
        .grant
        .owner
        .as_ref()
        .map(|owner| owner.account_id.clone())
        .or_else(|| credentials.account_id.clone())
}

/// `owedSchema`: a nonempty device, an account that is absent or a nonempty string, and an `at`.
fn owed_entry(entry: &Value) -> Option<OwedRevoke> {
    let object = entry.as_object()?;
    let account = match object.get("account") {
        None => None,
        Some(account) => Some(account.as_str().filter(|text| !text.is_empty())?.to_owned()),
    };
    Some(OwedRevoke {
        device: object
            .get("device")?
            .as_str()
            .filter(|text| !text.is_empty())?
            .to_owned(),
        account,
        at: object.get("at")?.as_str()?.to_owned(),
    })
}

/// A missing or malformed file owes nothing: a revoke that cannot be read back is one the
/// Devices page still covers. One bad entry makes the whole file malformed, as zod's array does.
fn read_owed(path: &Path) -> Vec<OwedRevoke> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(file) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    let Some(entries) = file.get("owed").and_then(Value::as_array) else {
        return Vec::new();
    };
    entries
        .iter()
        .map(owed_entry)
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
}

fn write_owed(path: &Path, owed: &[OwedRevoke]) -> std::io::Result<()> {
    if owed.is_empty() {
        return match fs::remove_file(path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    }
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        create_private_dir(parent)?;
    }
    let staging = staging_path(path);
    let text = serde_json::to_string(&OwedFile { owed }).map_err(std::io::Error::other)?;
    write_private_file(&staging, text.as_bytes()).inspect_err(|_| discard_staging(&staging))?;
    fs::rename(&staging, path).inspect_err(|_| discard_staging(&staging))
}

/// `new Date().toISOString()`.
fn iso_timestamp(now_ms: i64) -> std::io::Result<String> {
    DateTime::<Utc>::from_timestamp_millis(now_ms)
        .map(|at| at.to_rfc3339_opts(SecondsFormat::Millis, true))
        .ok_or_else(|| {
            std::io::Error::other("the clock reading is outside the representable date range")
        })
}

/// Records that `device`'s revoke is owed. Called under the credential lock, before its keys are
/// discarded. Returns how many of the oldest owes were dropped to keep the file bounded; the
/// caller reports them.
pub fn owe_revoke(
    path: &Path,
    device: &str,
    account: Option<&str>,
    now_ms: i64,
) -> std::io::Result<usize> {
    let mut owed: Vec<OwedRevoke> = read_owed(path)
        .into_iter()
        .filter(|entry| entry.device != device)
        .collect();
    owed.push(OwedRevoke {
        device: device.to_owned(),
        account: account.map(str::to_owned),
        at: iso_timestamp(now_ms)?,
    });
    let dropped = owed.len().saturating_sub(MAX_OWED);
    write_owed(path, &owed[dropped..])?;
    Ok(dropped)
}

/// One row of `GET /v1/devices` as `listedSchema` reads it.
struct ListedRow {
    id: String,
    kind: String,
    platform: String,
    current: bool,
    revoked: bool,
}

fn listed_row(device: &Value) -> Option<ListedRow> {
    let object = device.as_object()?;
    let text = |key: &str| object.get(key).and_then(Value::as_str);
    let revoked = match object.get("revokedAt")? {
        Value::Null => false,
        Value::String(_) => true,
        _ => return None,
    };
    Some(ListedRow {
        id: text("id").filter(|id| !id.is_empty())?.to_owned(),
        kind: text("kind")?.to_owned(),
        platform: text("platform")?.to_owned(),
        current: object.get("current")?.as_bool()?,
        revoked,
    })
}

/// `parseReply(listedSchema, ...)`.
fn parse_listed(reply: &Value) -> Result<Vec<ListedRow>, SignInError> {
    let invalid = || SignInError::new("The service returned an invalid response.", false);
    reply
        .get("devices")
        .and_then(Value::as_array)
        .ok_or_else(invalid)?
        .iter()
        .map(|device| listed_row(device).ok_or_else(invalid))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    Send,
    Keep,
    Drop,
    Expire,
}

/// What a fresh sign-in does with one owe, judged from its own account's device list. A device
/// the list does not hold belongs to another account (kept for a sign-in there) unless the owe
/// names this account (gone: settled). An owe only ever comes from an omo CLI logout, so it can
/// only name a CLI device of this computer's platform; one naming the desktop app's device, the
/// caller itself, or another platform is not this computer's sign-out: dropped unsent. (Browsers
/// are listed apart, in `browsers`, so an owe naming one is never in `devices`.) An owe that
/// names no account and that no sign-in lists can never be judged; past its lifetime it expires.
fn judge(
    entry: &OwedRevoke,
    listed: Option<&ListedRow>,
    account: Option<&str>,
    now_ms: i64,
) -> Result<Verdict, SignInError> {
    let Some(listed) = listed else {
        if let Some(owed_account) = entry.account.as_deref() {
            return Ok(if Some(owed_account) == account {
                Verdict::Drop
            } else {
                Verdict::Keep
            });
        }
        let expired = DateTime::parse_from_rfc3339(&entry.at)
            .is_ok_and(|at| now_ms - at.timestamp_millis() > OWED_LIFETIME_MS);
        return Ok(if expired {
            Verdict::Expire
        } else {
            Verdict::Keep
        });
    };
    if listed.current || listed.kind != "cli" || listed.platform != device_platform()?.as_str() {
        return Ok(Verdict::Drop);
    }
    Ok(if listed.revoked {
        Verdict::Drop
    } else {
        Verdict::Send
    })
}

fn is_sign_in_error(error: &(dyn Error + Send + Sync + 'static)) -> bool {
    error.is::<SignInError>() || error.is::<RequestFailure>() || error.is::<ApiRefusal>()
}

/// A refusal that can pass: no answer, a 5xx, or rate limiting. Anything else the service says is
/// lasting.
fn transient(error: &(dyn Error + Send + Sync + 'static)) -> bool {
    error
        .downcast_ref::<ApiRefusal>()
        .is_none_or(|refusal| refusal.status >= 500 || refusal.status == 429)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwedRevokeOutcome {
    /// Owes due here that could not be sent now (no answer, 5xx, 429); kept for the next sign-in.
    pub unsent: usize,
    /// The codes of lasting refusals; those owes are dropped, and only the Devices page can
    /// remove the device.
    pub refused: Vec<String>,
    /// Owes given up past their lifetime; only the Devices page can remove those devices.
    pub expired: usize,
}

pub struct SettleOptions<'a> {
    pub path: &'a Path,
    pub signed_in: &'a Credentials,
    pub now_ms: i64,
    pub request: &'a (dyn Fn(ServiceRequest) -> ServiceFuture + Send + Sync),
    /// Runs the action it is handed while the credential lock is held. The action is a future, so
    /// it does nothing until the lock's holder polls it.
    pub locked: &'a (dyn Fn(UnitFuture) -> UnitFuture + Send + Sync),
}

/// Sends the owed revokes this fresh sign-in can settle and forgets the settled ones. Anything
/// that is not a service answer (the list read, a file write, an abort) is an error, and the
/// caller reports it: the credential is already stored.
pub async fn settle_owed_revokes(
    options: SettleOptions<'_>,
) -> Result<OwedRevokeOutcome, BoxError> {
    let owed = read_owed(options.path);
    if owed.is_empty() {
        return Ok(OwedRevokeOutcome::default());
    }
    let headers = sync_request_headers(&options.signed_in.grant.token.access_token);
    let reply = (options.request)(ServiceRequest {
        method: Method::Get,
        path: "/v1/devices".to_owned(),
        headers: headers.clone(),
        body: None,
    })
    .await?;
    let listed = parse_listed(&reply)?;
    let account = account_of_credentials(options.signed_in);
    let mut settled: HashSet<String> = HashSet::new();
    let mut outcome = OwedRevokeOutcome::default();
    for entry in &owed {
        let verdict = judge(
            entry,
            listed.iter().find(|device| device.id == entry.device),
            account.as_deref(),
            options.now_ms,
        )?;
        if matches!(verdict, Verdict::Drop | Verdict::Expire) {
            settled.insert(entry.device.clone());
        }
        if verdict == Verdict::Expire {
            outcome.expired += 1;
        }
        if verdict != Verdict::Send {
            continue;
        }
        let sent = (options.request)(ServiceRequest {
            method: Method::Delete,
            path: format!("/v1/devices/{}", encode_uri_component(&entry.device)),
            headers: headers.clone(),
            body: None,
        })
        .await;
        let Err(error) = sent else {
            settled.insert(entry.device.clone());
            continue;
        };
        if !is_sign_in_error(error.as_ref()) {
            return Err(error);
        }
        if transient(error.as_ref()) {
            outcome.unsent += 1;
            continue;
        }
        settled.insert(entry.device.clone());
        // The list just showed the device in this account, so not_found means it is gone since:
        // nothing to report.
        match error.downcast_ref::<ApiRefusal>() {
            Some(refusal) if refusal.code.as_str() == "not_found" => {}
            Some(refusal) => outcome.refused.push(refusal.code.as_str().to_owned()),
            None => outcome.refused.push("refused".to_owned()),
        }
    }
    if !settled.is_empty() {
        let path = options.path.to_path_buf();
        let forget: UnitFuture = Box::pin(async move {
            let current: Vec<OwedRevoke> = read_owed(&path)
                .into_iter()
                .filter(|entry| !settled.contains(&entry.device))
                .collect();
            write_owed(&path, &current)?;
            Ok::<(), BoxError>(())
        });
        (options.locked)(forget).await?;
    }
    Ok(outcome)
}
