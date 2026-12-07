//! omo `packages/account-core/src/calls/show.ts`: `account.show` — the stored credential, the signed-out marker and the
//! sync pin, read here and nowhere else; nothing reaches the account service (omo#13440). The value is the record
//! `omo account show` prints.

use sha2::{Digest, Sha256};

use crate::protocol::{Credentials, DeviceRef, service_origin};
use crate::recovery_clock::{RecoveryClockReading, read_recovery_clock};
use crate::refresh_attempt::eligible_attempt;
use crate::signed_out_marker::{SignedOutMarker, read_signed_out_marker, signed_out_marker_path};

use super::audit::CallFailure;
use super::outcome::{CallOutcome, Refusal};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    Joined,
    NotJoined,
    CorruptPin,
}

impl SyncState {
    pub fn as_str(&self) -> &'static str {
        match self {
            SyncState::Joined => "joined",
            SyncState::NotJoined => "not_joined",
            SyncState::CorruptPin => "corrupt_pin",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountShown {
    SignedIn {
        device: DeviceRef,
        refresh_state: String,
        sync: Option<SyncState>,
        storage: Option<String>,
    },
    SignedOut {
        signed_out: Option<SignedOutMarker>,
        sync: Option<SyncState>,
        storage: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ShowRefusal {
    InvalidAccount,
}

impl Refusal for ShowRefusal {
    fn code(&self) -> &str {
        "invalid_account"
    }
}

/// `Pick<CredentialStore, "read" | "storage">`.
pub trait ShowStore {
    fn read(&self) -> Result<Option<Credentials>, CallFailure>;
    /// Where the shared sign-in lives, or would be kept (#7185b): the OS store, or Linux's private state file.
    fn storage(&self) -> Option<String>;
}

pub struct ShowDependencies<'a> {
    pub api: &'a str,
    pub store: &'a dyn ShowStore,
    pub home: Option<&'a str>,
    /// Whether this device joined memory sync for an account: its trust pin, read by the caller's memory core.
    pub sync_state: &'a dyn Fn(&str) -> SyncState,
    /// Defaults to the OS recovery clock. An uncertain fence is expired when this clock cannot prove the attempt.
    pub recovery_clock: Option<&'a dyn Fn() -> Option<RecoveryClockReading>>,
}

/// `credentialId(api)`: the sha256 hex of the service origin, the name every per-sign-in file carries.
pub fn credential_id(api: &str) -> Result<String, CallFailure> {
    let origin = service_origin(api).map_err(|error| CallFailure::Other(error.message))?;
    Ok(Sha256::digest(origin.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

/// `uncertain` is in progress only while a protocol-2 attempt is still eligible on this boot. No attempt, an
/// exhausted attempt, or one the recovery clock rejects (deadline, reboot, clock loss) is terminal: `omo token`
/// already ends that session, and the desktop must not treat it as a renewal still running.
fn reported_refresh_state(
    current: &Credentials,
    origin: &str,
    clock: &dyn Fn() -> Option<RecoveryClockReading>,
) -> Result<String, CallFailure> {
    if current.refresh_state.as_deref() != Some("uncertain") {
        return Ok(current
            .refresh_state
            .clone()
            .unwrap_or_else(|| "ok".to_string()));
    }
    let expired = || Ok("expired".to_string());
    let Some(attempt) = &current.refresh_attempt else {
        return expired();
    };
    if attempt.is_null() {
        return expired();
    }
    if attempt.get("state").and_then(serde_json::Value::as_str) == Some("exhausted") {
        return expired();
    }
    let Some(owner) = &current.grant.owner else {
        return expired();
    };
    let origin = service_origin(origin).map_err(|error| CallFailure::Other(error.message))?;
    let eligible = eligible_attempt(
        attempt,
        &origin,
        owner,
        &current.grant.token.refresh_token,
        clock().as_ref(),
    );
    Ok(if eligible.is_none() {
        "expired"
    } else {
        "uncertain"
    }
    .to_string())
}

pub fn account_show(
    deps: &ShowDependencies<'_>,
    account: Option<&str>,
) -> Result<CallOutcome<AccountShown, ShowRefusal>, CallFailure> {
    if account == Some("") {
        return Ok(CallOutcome::refused_with(ShowRefusal::InvalidAccount));
    }
    let current = deps.store.read()?;
    let sync = account.map(|account| (deps.sync_state)(account));
    let storage = deps.store.storage();
    if let Some(current) = current {
        let clock: &dyn Fn() -> Option<RecoveryClockReading> = match deps.recovery_clock {
            Some(clock) => clock,
            None => &read_recovery_clock,
        };
        return Ok(CallOutcome::ok(AccountShown::SignedIn {
            device: current.grant.device.clone(),
            refresh_state: reported_refresh_state(&current, deps.api, clock)?,
            sync,
            storage,
        }));
    }
    let home = match deps.home {
        Some(home) => home.to_string(),
        None => dirs::home_dir()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default(),
    };
    let marker = read_signed_out_marker(&signed_out_marker_path(&home, &credential_id(deps.api)?));
    Ok(CallOutcome::ok(AccountShown::SignedOut {
        signed_out: marker,
        sync,
        storage,
    }))
}
