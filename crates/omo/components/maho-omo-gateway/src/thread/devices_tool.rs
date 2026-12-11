//! The FAP `devices` tool: the devices a thread can be created on, by name (#15871).
//!
//! Upstream counterpart: `thread/tools/devices.ts` and `thread/contracts/devices.ts`. omo reaches every device of
//! the account through its account relay, so each device is one relay device of its own name. The answer names each
//! device by its account name and carries no device id, address or host name.

use serde::{Deserialize, Serialize};

use super::remote::ports::RemoteThreadSurface;
use super::remote::remote_ops::remote_ready;

// The name this device carries when the account does not name it: never the host name, which the answer must not carry.
const UNNAMED_HERE: &str = "local";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRelayEntry {
    pub name: String,
    pub online: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
}

/// No device id, address or host name: a name, its state, whether it is this machine, and its relay entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceEntry {
    pub name: String,
    pub state: String,
    pub local: bool,
    pub relay: Vec<DeviceRelayEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicesOk {
    pub kind: String,
    pub transport: String,
    pub devices: Vec<DeviceEntry>,
    /// Why the account's other devices could not be listed: the relay's refusal code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_error: Option<String>,
}

fn entry(name: &str, online: bool, local: bool, platform: Option<&str>) -> DeviceEntry {
    DeviceEntry {
        name: name.to_owned(),
        state: if online { "online" } else { "offline" }.to_owned(),
        local,
        relay: vec![DeviceRelayEntry {
            name: name.to_owned(),
            online,
            platform: platform.map(str::to_owned),
        }],
    }
}

fn here_only(relay_error: &str) -> DevicesOk {
    DevicesOk {
        kind: "ok".to_owned(),
        transport: "relay".to_owned(),
        devices: vec![DeviceEntry {
            name: UNNAMED_HERE.to_owned(),
            state: "online".to_owned(),
            local: true,
            relay: Vec::new(),
        }],
        relay_error: Some(relay_error.to_owned()),
    }
}

/// FAP `devices` over the account relay: this device first, then the account's other devices by name. A device
/// service that is not set up or a roster that fails still answers this device, with `relay_error` naming why the
/// rest are missing.
pub async fn omo_devices(remote: Option<&RemoteThreadSurface>) -> DevicesOk {
    let Some(remote) = remote else {
        return here_only("no_remote");
    };
    let ready = match remote_ready(remote).await {
        Ok(ready) => ready,
        Err(refusal) => return here_only(&refusal.code.to_string()),
    };
    let here_name = remote.sessions.this_device_name().await;
    let roster = remote.sessions.devices().await;
    let Ok(roster) = roster else {
        return here_only("host_unavailable");
    };
    let here_id = ready.here.as_deref();
    let own = roster
        .iter()
        .find(|device| Some(device.device.as_str()) == here_id);
    let here_label = own
        .map(|device| device.label.clone())
        .or(here_name)
        .unwrap_or_else(|| UNNAMED_HERE.to_owned());
    let mut devices = vec![entry(
        &here_label,
        true,
        true,
        own.and_then(|device| device.platform.as_deref()),
    )];
    for device in roster
        .iter()
        .filter(|device| Some(device.device.as_str()) != here_id)
    {
        devices.push(entry(
            &device.label,
            device.online,
            false,
            device.platform.as_deref(),
        ));
    }
    DevicesOk {
        kind: "ok".to_owned(),
        transport: "relay".to_owned(),
        devices,
        relay_error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn here_only_names_the_relay_reason_and_no_ids() {
        let answer = here_only("relay_requires_paid_plan");
        assert_eq!(answer.kind, "ok");
        assert_eq!(answer.transport, "relay");
        assert_eq!(answer.devices.len(), 1);
        assert_eq!(answer.devices[0].name, "local");
        assert!(answer.devices[0].local);
        assert!(answer.devices[0].relay.is_empty());
        assert_eq!(
            answer.relay_error.as_deref(),
            Some("relay_requires_paid_plan")
        );
    }

    #[test]
    fn entry_carries_name_state_and_relay_without_ids() {
        let device = super::super::remote::ports::RemoteDevice {
            device: "dev-secret-id".to_owned(),
            label: "studio".to_owned(),
            online: false,
            platform: Some("darwin".to_owned()),
            kind: None,
            last_seen_ms: Some(0),
        };
        let listed = entry(
            &device.label,
            device.online,
            false,
            device.platform.as_deref(),
        );
        assert_eq!(listed.name, "studio");
        assert_eq!(listed.state, "offline");
        assert!(!listed.local);
        assert_eq!(listed.relay[0].platform.as_deref(), Some("darwin"));
    }
}
