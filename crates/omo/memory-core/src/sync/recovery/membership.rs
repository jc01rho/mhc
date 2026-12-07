//! Source: packages/memory-core/src/sync/recovery/membership.ts.

use super::{
    RecoveryError,
    phrase_hints::{ServedPhraseHints, served_phrase_hints},
    ports::{AppendResult, KeyringAppendRequest, PortFuture, RecoveryTransport},
    salt_inputs::parse_salt_inputs,
    served_chain::{ServedRefusal, load_served_chain},
};
use crate::sync::crypto::{
    anchor::{ChainAnchor, TrustAnchor},
    rejection::RejectionCounter,
    trust_pin::{PinLoad, load_trust_anchor},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MembershipRefusal {
    Unavailable,
    Unverified,
    PinConflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecoveryMethod {
    Passkey,
    Phrase,
    Both,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RecoveryStatusBlocker {
    PinCorrupt,
    PinConflict,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RecoveryStatus {
    Available {
        method: RecoveryMethod,
        member: bool,
    },
    Blocked {
        blocked: RecoveryStatusBlocker,
    },
}

pub struct RecoveryStatusInput<'a> {
    pub transport: &'a dyn RecoveryTransport,
    pub account: &'a str,
    pub state_dir: &'a Path,
    pub device_id: &'a str,
}

struct CachedKeys<'a> {
    source: &'a dyn RecoveryTransport,
    keys: Value,
    entries: Option<Value>,
}

impl RecoveryTransport for CachedKeys<'_> {
    fn list_keys(&self) -> PortFuture<'_, Value> {
        Box::pin(async { Ok(self.keys.clone()) })
    }

    fn list_entries(&self) -> PortFuture<'_, Value> {
        if let Some(entries) = &self.entries {
            return Box::pin(async move { Ok(entries.clone()) });
        }
        self.source.list_entries()
    }

    fn list_recovery_wraps(&self) -> PortFuture<'_, Value> {
        self.source.list_recovery_wraps()
    }

    fn append_keys(&self, request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        self.source.append_keys(request)
    }

    fn recovery_join(&self, request: KeyringAppendRequest) -> PortFuture<'_, AppendResult> {
        self.source.recovery_join(request)
    }
}

pub async fn pinned_membership(
    transport: &dyn RecoveryTransport,
    account: &str,
    rejections: &mut RejectionCounter,
    anchor: &TrustAnchor,
    device_id: &str,
) -> Result<Result<bool, MembershipRefusal>, RecoveryError> {
    let keys = transport.list_keys().await?;
    let entries = transport.list_entries().await?;
    let cached = CachedKeys {
        source: transport,
        keys,
        entries: Some(entries.clone()),
    };
    let served = load_served_chain(
        &cached,
        account,
        rejections,
        ChainAnchor::Pinned(anchor.clone()),
    )
    .await?;
    Ok(match served {
        Ok(state) => Ok(state
            .authority()
            .is_some_and(|authority| authority.members.contains_key(device_id))),
        Err(ServedRefusal::Unavailable) => Err(MembershipRefusal::Unavailable),
        Err(ServedRefusal::AnchorMismatch) => Err(MembershipRefusal::PinConflict),
        Err(ServedRefusal::Unverified) => {
            // A hostile or half-served list is reported as a lasting pin conflict only when every
            // row is a well-formed object and the genesis row (seq 1) names a different chain.
            let keys = cached.keys.as_array();
            let well_formed = entries
                .as_array()
                .zip(keys)
                .is_some_and(|(rows, keys)| rows.iter().chain(keys.iter()).all(Value::is_object));
            let other_genesis = well_formed
                && keys
                    .and_then(|keys| keys.iter().find(|key| key["seq"].as_u64() == Some(1)))
                    .and_then(|key| key["digest"].as_str())
                    .is_some_and(|digest| digest != anchor.genesis_digest());
            Err(if other_genesis {
                MembershipRefusal::PinConflict
            } else {
                MembershipRefusal::Unverified
            })
        }
    })
}

pub async fn read_recovery_status(
    input: RecoveryStatusInput<'_>,
) -> Result<Option<RecoveryStatus>, RecoveryError> {
    let pin = match load_trust_anchor(input.state_dir, input.account)? {
        PinLoad::Loaded { anchor } => Some(anchor),
        PinLoad::Refused {
            reason: "corrupt_pin",
            ..
        } => {
            return Ok(Some(RecoveryStatus::Blocked {
                blocked: RecoveryStatusBlocker::PinCorrupt,
            }));
        }
        PinLoad::Refused { .. } => None,
    };
    let cached = CachedKeys {
        source: input.transport,
        keys: input.transport.list_keys().await?,
        entries: None,
    };
    let member = if let Some(anchor) = pin {
        let mut rejections = RejectionCounter::default();
        match pinned_membership(
            &cached,
            input.account,
            &mut rejections,
            &anchor,
            input.device_id,
        )
        .await?
        {
            Ok(member) => member,
            Err(MembershipRefusal::PinConflict) => {
                return Ok(Some(RecoveryStatus::Blocked {
                    blocked: RecoveryStatusBlocker::PinConflict,
                }));
            }
            Err(MembershipRefusal::Unavailable | MembershipRefusal::Unverified) => return Ok(None),
        }
    } else {
        false
    };
    let Ok(salts) = parse_salt_inputs(&cached.keys) else {
        return Ok(None);
    };
    let ServedPhraseHints::Ok(hints) = served_phrase_hints(&cached).await? else {
        return Ok(None);
    };
    let method = match (!salts.is_empty(), !hints.is_empty()) {
        (true, true) => RecoveryMethod::Both,
        (true, false) => RecoveryMethod::Passkey,
        (false, true) => RecoveryMethod::Phrase,
        (false, false) => RecoveryMethod::None,
    };
    Ok(Some(RecoveryStatus::Available { method, member }))
}

#[cfg(test)]
#[path = "membership_tests.rs"]
mod tests;
