//! omo `packages/account-core/src/calls/hand-over.ts`: `account.credentials.handOver`. The order is the security
//! contract. To a terminal: classify (steps 1-3), the custody log's started record (unwritable: nothing moves), the
//! confirmation code (step 4), then the store is read and the value shown once (step 5). To a peer: the channel is
//! opened and the peer verified before the store is read. The value never reaches the answer, a refusal or the log.

use crate::protocol::{Credentials, DeviceRef};

use super::audit::{AuditLog, AuditOutcome, CallFailure, Capability};
use super::outcome::{CallOutcome, Refusal};

const CAPABILITY: Capability = Capability::CredentialsHandOver;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalDestination {
    pub tty: String,
    pub session_id: u64,
    pub leader_pid: u32,
    pub leader_started_at: String,
    pub host_identity: String,
    pub host_pid: Option<u32>,
    pub host_started_at: Option<String>,
    pub uid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerDestination {
    pub executable_identity: String,
    pub pid: u32,
    pub started_at: String,
    pub allowlist_entry: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Destination {
    Terminal(TerminalDestination),
    Peer(PeerDestination),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerRef {
    pub pid: u32,
    pub started_at: String,
}

/// `TerminalRefusal`: the terminal check refused at one of its four steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalRefusal {
    pub step: u8,
    pub reason: String,
    pub holder_class: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Classified {
    Admitted(TerminalDestination),
    Refused(TerminalRefusal),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Confirmation {
    Confirmed(TerminalDestination),
    Refused(TerminalRefusal),
}

/// `terminal.show`: hands the record text to the admitted terminal exactly once.
pub type TerminalShow<'a> = dyn Fn(&str) -> Result<(), CallFailure> + 'a;

pub type PeerWrite<'a> = dyn Fn(&str) -> Result<(), CallFailure> + 'a;

pub enum PeerChannel<'a> {
    Verified {
        identity: PeerDestination,
        write: Box<PeerWrite<'a>>,
    },
    Unverified {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandOverRefusal {
    /// `terminal_not_admitted`: the step that refused, in `step`.
    TerminalNotAdmitted(TerminalRefusal),
    PeerNotAdmitted {
        reason: String,
    },
    SignedOut,
    AuditUnavailable,
}

impl HandOverRefusal {
    pub fn step(&self) -> Option<u8> {
        match self {
            HandOverRefusal::TerminalNotAdmitted(refusal) => Some(refusal.step),
            _ => None,
        }
    }
}

impl Refusal for HandOverRefusal {
    fn code(&self) -> &str {
        match self {
            HandOverRefusal::TerminalNotAdmitted(_) => "terminal_not_admitted",
            HandOverRefusal::PeerNotAdmitted { .. } => "peer_not_admitted",
            HandOverRefusal::SignedOut => "signed_out",
            HandOverRefusal::AuditUnavailable => "audit_unavailable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HandOverWhat {
    AccessToken,
    StoredCredential,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandOverTo {
    Terminal,
    Peer(PeerRef),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandedOver {
    pub delivered: bool,
    pub device: DeviceRef,
    pub expires_at: String,
    pub destination: Destination,
}

pub struct HandOverDependencies<'a> {
    pub classify: &'a dyn Fn() -> Classified,
    pub confirm: &'a dyn Fn(&TerminalDestination) -> Confirmation,
    pub show: &'a TerminalShow<'a>,
    pub open_peer: &'a dyn Fn(&PeerRef) -> PeerChannel<'a>,
    pub read: &'a dyn Fn() -> Result<Option<Credentials>, CallFailure>,
    pub custody: &'a dyn AuditLog,
}

fn record_of(what: HandOverWhat, stored: &Credentials) -> String {
    match what {
        HandOverWhat::AccessToken => serde_json::json!({
            "access_token": stored.grant.token.access_token,
            "expires_at": stored.grant.token.access_token_expires_at,
            "device": {
                "id": stored.grant.device.id,
                "name": stored.grant.device.name,
            },
        })
        .to_string(),
        HandOverWhat::StoredCredential => {
            serde_json::to_string(stored).unwrap_or_else(|_| "{}".to_string())
        }
    }
}

fn handed_over(stored: &Credentials, destination: Destination) -> HandedOver {
    HandedOver {
        delivered: true,
        device: stored.grant.device.clone(),
        expires_at: stored.grant.token.access_token_expires_at.clone(),
        destination,
    }
}

fn refused(refusal: TerminalRefusal) -> CallOutcome<HandedOver, HandOverRefusal> {
    CallOutcome::refused_with(HandOverRefusal::TerminalNotAdmitted(refusal))
}

fn to_terminal(
    deps: &HandOverDependencies<'_>,
    what: HandOverWhat,
) -> Result<CallOutcome<HandedOver, HandOverRefusal>, CallFailure> {
    let destination = match (deps.classify)() {
        Classified::Refused(refusal) => {
            deps.custody.refused(CAPABILITY, "terminal_not_admitted");
            return Ok(refused(refusal));
        }
        Classified::Admitted(destination) => destination,
    };
    let operation = deps.custody.begin(CAPABILITY);
    if !operation.recorded() {
        return Ok(CallOutcome::refused_with(HandOverRefusal::AuditUnavailable));
    }
    let confirmed = match (deps.confirm)(&destination) {
        Confirmation::Refused(refusal) => {
            operation.end(AuditOutcome::Refused, Some("terminal_not_admitted"));
            return Ok(refused(refusal));
        }
        Confirmation::Confirmed(destination) => destination,
    };
    let stored = match (deps.read)() {
        Ok(Some(stored)) => stored,
        Ok(None) => {
            operation.end(AuditOutcome::Refused, Some("signed_out"));
            return Ok(CallOutcome::refused_with(HandOverRefusal::SignedOut));
        }
        Err(error) => {
            operation.end(AuditOutcome::Failed, Some("not_delivered"));
            return Err(error);
        }
    };
    if let Err(error) = (deps.show)(&record_of(what, &stored)) {
        operation.end(AuditOutcome::Failed, Some("not_delivered"));
        return Err(error);
    }
    let delivered = handed_over(&stored, Destination::Terminal(confirmed));
    // Past the delivery, a terminal record that cannot be written never turns it into "not delivered".
    let _ = operation.end(AuditOutcome::Ok, None);
    Ok(CallOutcome::ok(delivered))
}

fn to_peer(
    deps: &HandOverDependencies<'_>,
    what: HandOverWhat,
    peer: &PeerRef,
) -> Result<CallOutcome<HandedOver, HandOverRefusal>, CallFailure> {
    let (identity, write) = match (deps.open_peer)(peer) {
        PeerChannel::Unverified { reason } => {
            deps.custody.refused(CAPABILITY, "peer_not_admitted");
            return Ok(CallOutcome::refused_with(
                HandOverRefusal::PeerNotAdmitted { reason },
            ));
        }
        PeerChannel::Verified { identity, write } => (identity, write),
    };
    let operation = deps.custody.begin(CAPABILITY);
    if !operation.recorded() {
        return Ok(CallOutcome::refused_with(HandOverRefusal::AuditUnavailable));
    }
    let stored = match (deps.read)() {
        Ok(Some(stored)) => stored,
        Ok(None) => {
            operation.end(AuditOutcome::Refused, Some("signed_out"));
            return Ok(CallOutcome::refused_with(HandOverRefusal::SignedOut));
        }
        Err(error) => {
            operation.end(AuditOutcome::Failed, Some("not_delivered"));
            return Err(error);
        }
    };
    if let Err(error) = write(&record_of(what, &stored)) {
        operation.end(AuditOutcome::Failed, Some("not_delivered"));
        return Err(error);
    }
    let delivered = handed_over(&stored, Destination::Peer(identity));
    let _ = operation.end(AuditOutcome::Ok, None);
    Ok(CallOutcome::ok(delivered))
}

pub fn account_hand_over(
    deps: &HandOverDependencies<'_>,
    what: HandOverWhat,
    to: &HandOverTo,
) -> Result<CallOutcome<HandedOver, HandOverRefusal>, CallFailure> {
    match to {
        HandOverTo::Terminal => to_terminal(deps, what),
        HandOverTo::Peer(peer) => to_peer(deps, what, peer),
    }
}
