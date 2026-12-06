//! omo `packages/account-core/src/credential-owner.ts`: `CredentialOwner` and its schemas.

use regex::Regex;
use serde::{Deserialize, Serialize};

/// `^[A-Za-z0-9_-]{1,128}$` — the identity fields.
fn identity() -> Regex {
    Regex::new(r"^[A-Za-z0-9_-]{1,128}$").expect("static regex")
}

/// `^[\x21-\x7e]{1,4096}$` — printable ASCII without space.
fn owner_handle() -> Regex {
    Regex::new(r"^[\x21-\x7e]{1,4096}$").expect("static regex")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CredentialOwner {
    pub account_id: String,
    pub device_id: String,
    pub family_id: String,
    pub generation: u64,
    pub owner_handle: String,
}

impl CredentialOwner {
    /// The zod schema's checks: identity regexes, a positive safe integer generation, and
    /// the printable-ASCII owner handle.
    pub fn validate(&self) -> Result<(), String> {
        for (field, value) in [
            ("accountId", &self.account_id),
            ("deviceId", &self.device_id),
            ("familyId", &self.family_id),
        ] {
            if !identity().is_match(value) {
                return Err(format!("{field} must match ^[A-Za-z0-9_-]{{1,128}}$"));
            }
        }
        if self.generation == 0 {
            return Err("generation must be a positive integer".to_string());
        }
        if !owner_handle().is_match(&self.owner_handle) {
            return Err("ownerHandle must match ^[\\x21-\\x7e]{1,4096}$".to_string());
        }
        Ok(())
    }

    /// `sameStableOwner`: the stable identity fields, ignoring `generation`.
    pub fn same_stable_owner(&self, other: &CredentialOwner) -> bool {
        self.account_id == other.account_id
            && self.device_id == other.device_id
            && self.family_id == other.family_id
            && self.owner_handle == other.owner_handle
    }
}
