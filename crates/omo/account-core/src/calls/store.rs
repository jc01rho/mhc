//! omo `packages/account-core/src/calls/store.ts`: `account.store.status`, `enable` and `disable` — OmO's own keychain
//! for a Mac whose login keychain stays locked. Each answers typed fields only; `omo account store` renders its line
//! and its notes from them.
//!
//! `storeSwitchPort` (the switch over the keychain helper under the credential lock) needs the helper's dedicated
//! store and `StoreSwitchError`, which are the keychain-helper slice's; the calls here take the switch as
//! [`StorePort`], as the TS calls do.

use super::audit::{AuditLog, Audited, CallFailure, Capability, audited};
use super::outcome::{CallOutcome, Refusal};

/// Which keychain holds the sign-in: OmO's own while the dedicated store is active, else the login keychain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Storage {
    Omo,
    Login,
}

impl Storage {
    pub fn as_str(&self) -> &'static str {
        match self {
            Storage::Omo => "omo",
            Storage::Login => "login",
        }
    }
}

/// `DedicatedStoreState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedicatedStoreState {
    Absent,
    Inactive,
    Active,
}

pub fn store_of(state: DedicatedStoreState) -> Storage {
    if state == DedicatedStoreState::Active {
        Storage::Omo
    } else {
        Storage::Login
    }
}

/// Where the sign-in lives: OmO's own keychain once it is active, else the login keychain. The path is the store's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStatus {
    pub store: Storage,
    pub state: DedicatedStoreState,
    pub path: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnableMove {
    Copied,
    None,
    KeptActive,
    LeftLocked,
    LeftUnreadable,
}

impl EnableMove {
    pub fn as_str(&self) -> &'static str {
        match self {
            EnableMove::Copied => "copied",
            EnableMove::None => "none",
            EnableMove::KeptActive => "kept-active",
            EnableMove::LeftLocked => "left-locked",
            EnableMove::LeftUnreadable => "left-unreadable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreEnabled {
    pub created: bool,
    pub moved: EnableMove,
    pub login_leftover: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisableMove {
    Copied,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreDisabled {
    pub moved: DisableMove,
    pub erased: bool,
    pub damaged_left_in_place: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreRefusal {
    MacosOnly,
    HelperUnavailable,
    /// The helper refused a step of the switch; `message` is this module's or the helper refusal table's own words.
    SwitchFailed {
        message: String,
        store: Storage,
    },
}

impl Refusal for StoreRefusal {
    fn code(&self) -> &str {
        match self {
            StoreRefusal::MacosOnly => "macos_only",
            StoreRefusal::HelperUnavailable => "helper_unavailable",
            StoreRefusal::SwitchFailed { .. } => "switch_failed",
        }
    }
}

/// The credential store's switch as the root's port reaches it: `status`, `enable` and `disable` are its
/// operations; `platform` and `available` are what the calls check before any operation runs. `enable` and
/// `disable` answer only `helper_unavailable` or `switch_failed` as a refusal.
pub trait StorePort {
    /// Node's `process.platform`: `"darwin"` on a Mac.
    fn platform(&self) -> &str;
    fn available(&self) -> Result<bool, CallFailure>;
    fn status(&self) -> StoreStatus;
    fn enable(&self) -> Result<CallOutcome<StoreEnabled, StoreRefusal>, CallFailure>;
    fn disable(
        &self,
        discard: bool,
    ) -> Result<CallOutcome<StoreDisabled, StoreRefusal>, CallFailure>;
}

fn ready(port: &dyn StorePort) -> Result<Option<StoreRefusal>, CallFailure> {
    if port.platform() != "darwin" {
        return Ok(Some(StoreRefusal::MacosOnly));
    }
    Ok(if port.available()? {
        None
    } else {
        Some(StoreRefusal::HelperUnavailable)
    })
}

pub fn store_status(port: &dyn StorePort) -> StoreStatus {
    port.status()
}

/// Each switch moves the stored credential between keychains, so it writes custody records (security design 8.2).
pub fn store_enable(
    port: &dyn StorePort,
    custody: Option<&dyn AuditLog>,
) -> Result<CallOutcome<Audited<StoreEnabled>, StoreRefusal>, CallFailure> {
    audited(
        custody,
        Capability::StoreEnable,
        || match ready(port)? {
            None => port.enable(),
            Some(refusal) => Ok(CallOutcome::refused_with(refusal)),
        },
        None,
    )
}

pub fn store_disable(
    port: &dyn StorePort,
    discard: bool,
    custody: Option<&dyn AuditLog>,
) -> Result<CallOutcome<Audited<StoreDisabled>, StoreRefusal>, CallFailure> {
    audited(
        custody,
        Capability::StoreDisable,
        || match ready(port)? {
            None => port.disable(discard),
            Some(refusal) => Ok(CallOutcome::refused_with(refusal)),
        },
        None,
    )
}
