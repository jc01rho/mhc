//! omo `packages/account-core/src/devices.ts` (pure mapping): the `GET /v1/devices` listed
//! row, its schema checks, and the `live` mapping that drops revoked rows. The HTTP call
//! itself (`listLiveDevices`, `isDeviceRevoked`, `revokeDevice`, `renameDevice`) needs
//! `Session` and is open scope for a later slice.

use serde::Deserialize;

use crate::live_device::LiveDevice;

/// One row of `GET /v1/devices` as `listedSchema` parses it. `revokedAt` is required but
/// nullable in the TS schema; serde's implicit `Option` default also accepts a missing key
/// (recorded divergence).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListedDevice {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub platform: Option<String>,
    #[serde(default)]
    pub created_at: Option<String>,
    #[serde(default)]
    pub last_seen_at: Option<String>,
    #[serde(default)]
    pub current: Option<bool>,
    pub revoked_at: Option<String>,
    #[serde(default)]
    pub machine_bound: Option<bool>,
    #[serde(default)]
    pub syncing: Option<bool>,
    #[serde(default, deserialize_with = "crate::live_device::present_or_null")]
    pub sync_principal: Option<Option<String>>,
}

fn nonempty(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        Err(format!("{field} must be nonempty"))
    } else {
        Ok(())
    }
}

impl ListedDevice {
    /// The zod schema's checks: nonempty id/name/timestamps, nonempty sync principal.
    pub fn validate(&self) -> Result<(), String> {
        nonempty("id", &self.id)?;
        nonempty("name", &self.name)?;
        for (field, value) in [
            ("createdAt", &self.created_at),
            ("lastSeenAt", &self.last_seen_at),
            ("revokedAt", &self.revoked_at),
        ] {
            if let Some(v) = value {
                nonempty(field, v)?;
            }
        }
        if let Some(Some(p)) = &self.sync_principal {
            nonempty("syncPrincipal", p)?;
        }
        Ok(())
    }

    /// The `live` mapping: optional fields stay absent, `current` defaults to false.
    pub fn to_live(&self) -> LiveDevice {
        LiveDevice {
            id: self.id.clone(),
            name: self.name.clone(),
            kind: self.kind.clone(),
            platform: self.platform.clone(),
            created_at: self.created_at.clone(),
            last_seen_at: self.last_seen_at.clone(),
            machine_bound: self.machine_bound,
            syncing: self.syncing,
            sync_principal: self.sync_principal.clone(),
            current: self.current.unwrap_or(false),
        }
    }
}

/// The live list: rows whose `revokedAt` is null, mapped through `live`.
pub fn live_devices(listed: Vec<ListedDevice>) -> Vec<LiveDevice> {
    listed
        .into_iter()
        .filter(|d| d.revoked_at.is_none())
        .map(|d| d.to_live())
        .collect()
}
