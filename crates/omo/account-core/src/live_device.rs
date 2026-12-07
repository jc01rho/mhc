//! omo `packages/account-core/src/live-device.ts`: `LiveDevice` — a device the account
//! still lists as signed in; `current` is the device whose token made the request.

use serde::{Deserialize, Deserializer, Serialize};

/// Keeps the three states of an optional nullable field apart: a missing key stays `None`
/// (through `#[serde(default)]`), `null` is `Some(None)`, a value is `Some(Some(_))`.
pub(crate) fn present_or_null<'de, D>(deserializer: D) -> Result<Option<Option<String>>, D::Error>
where
    D: Deserializer<'de>,
{
    Option::<String>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveDevice {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_bound: Option<bool>,
    /// Whether the device takes part in the account's memory sync; absent when the service
    /// is older than the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syncing: Option<bool>,
    /// The id memory sync names this device by (derived from its signing key), as the
    /// service lists it: `Some(None)` when its key is not one a sync keyring could hold,
    /// `None` when the service is older than the field.
    #[serde(
        default,
        deserialize_with = "present_or_null",
        skip_serializing_if = "Option::is_none"
    )]
    pub sync_principal: Option<Option<String>>,
    pub current: bool,
}
