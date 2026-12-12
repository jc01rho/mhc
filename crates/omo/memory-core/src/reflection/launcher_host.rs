//! Whether a reflection lock's launcher ran on this machine (#11818, #11822).
//!
//! Port of `reflection/launcher-host.ts` (omo 37a7995517). A reservation records a
//! domain-separated hash of the platform hardware id (never the raw id) next to the hostname.
//! Equal hashes mean this machine, whatever either hostname says, so a renamed host still
//! reclaims its own dead lock; different hashes mean another machine, even under the same
//! hostname. A record without a hash (written before it existed, or on a platform with no id)
//! keeps the exact hostname rule. A recorded hash this machine cannot match because it has no
//! id is unknown: never local. The id is read only when the record carries one, so legacy
//! records cost no lookup.
//!
//! Known limitation (shared with upstream): cloned container images can share one
//! `/etc/machine-id`, so two hosts cloned from one image and sharing a memory directory can
//! present the same machine hash. This rule then treats a foreign lock as local; a live run
//! is still protected by its launcher PID liveness checks downstream, but a dead foreign
//! lock may be reclaimed. Hostname is intentionally not consulted when both hashes exist.

use std::sync::Mutex;

use crate::support::sha256::sha256_hex;

/// Who owns a reflection lock: this machine, another machine, or a machine we cannot identify.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LauncherHostOwnership {
    Local,
    OtherHost,
    MachineUnknown,
}

/// The probes an ownership decision reads: the local hostname and this machine's launcher hash.
pub trait LauncherHostProbe {
    fn hostname(&self) -> String;
    /// This machine's launcher machine hash, or `None` when the platform has no hardware id.
    fn machine_id(&self) -> Option<String>;
}

/// Domain-separated hash of the platform hardware id; the record never carries the raw id.
pub fn launcher_machine_hash(hardware_id: &str) -> String {
    sha256_hex(format!("omo-reflection-launcher-machine:{hardware_id}").as_bytes())
}

/// Memoizes only a found id: a lookup that finds none is retried by the next call.
pub fn create_launcher_machine_id_reader<R>(read_id: R) -> impl Fn() -> Option<String>
where
    R: Fn() -> Option<String> + Send + Sync + 'static,
{
    let found: Mutex<Option<String>> = Mutex::new(None);
    move || {
        {
            let guard = found
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(id) = guard.as_deref() {
                return Some(id.to_owned());
            }
        }
        let id = read_id()?;
        let hash = launcher_machine_hash(&id);
        *found
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(hash.clone());
        Some(hash)
    }
}

/// The process-wide machine-id reader: memoized after the first successful lookup
/// (clippy::type_complexity wants the nested trait object factored out).
type MachineIdReader = Box<dyn Fn() -> Option<String> + Send + Sync>;

static PROCESS_READER: Mutex<Option<MachineIdReader>> = Mutex::new(None);

/// This machine's launcher machine hash, memoized after the first successful lookup.
pub fn current_launcher_machine_id() -> Option<String> {
    let mut guard = PROCESS_READER
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if guard.is_none() {
        *guard = Some(Box::new(create_launcher_machine_id_reader(|| {
            crate::sync::item::machine_id::read_hardware_id()
        })));
    }
    let reader = guard.as_ref().expect("reader installed");
    reader()
}

/// The one ownership rule behind the stale-holder verdict, the stale-lock reaper, prelaunch
/// reconciliation and both doctor surfaces. `recorded_machine_id` is the `launcherMachineId`
/// field of the record; anything that is not a string is a legacy record and falls back to the
/// exact hostname comparison.
pub fn launcher_host_ownership(
    hostname: &str,
    recorded_machine_id: Option<&str>,
    probe: &dyn LauncherHostProbe,
) -> LauncherHostOwnership {
    let Some(recorded) = recorded_machine_id else {
        return if hostname == probe.hostname() {
            LauncherHostOwnership::Local
        } else {
            LauncherHostOwnership::OtherHost
        };
    };
    match probe.machine_id() {
        None => LauncherHostOwnership::MachineUnknown,
        Some(current) if current == recorded => LauncherHostOwnership::Local,
        Some(_) => LauncherHostOwnership::OtherHost,
    }
}

#[cfg(test)]
#[path = "launcher_host_tests.rs"]
mod tests;
