//! omo `packages/account-core/src/machine-digest.ts` (pure parts): the machine digest and
//! the health-capability check. `readMachineDigest` needs memory-core's `readHardwareId`,
//! which the fork has not ported yet; open scope.

use sha2::{Digest, Sha256};

/// The discovery capability that says the service accepts and enforces `machineDigest`
/// (#6503 final contract section 4).
pub const MACHINE_IDENTITY_CAPABILITY: &str = "hardware-digest-v1";

/// `SHA256(UTF8("omo-machine-v1" + normalizedHardwareId))`, lowercase hex: the only form
/// the hardware id leaves the machine in.
pub fn machine_digest_of(hardware_id: &str) -> String {
    let digest = Sha256::digest(format!("omo-machine-v1{hardware_id}").as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether a `/v1/health` reply advertises `capabilities.machineIdentity:
/// "hardware-digest-v1"`.
pub fn advertises_machine_identity(health: &serde_json::Value) -> bool {
    health
        .get("capabilities")
        .and_then(|c| c.get("machineIdentity"))
        .and_then(|v| v.as_str())
        == Some(MACHINE_IDENTITY_CAPABILITY)
}
