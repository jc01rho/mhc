//! omo `packages/account-core/src/keychain-helper/process-state.ts`: the state design 3.2 and
//! 3.6 require once per PROCESS.
//!
//! The store is bundled separately into more than one sidecar loaded in one process, so module
//! state would give each copy its own. Upstream keeps one record on `globalThis` under a registered
//! symbol; a statically linked Rust binary has exactly one copy of this crate in a process, so the
//! single `OnceLock` record below is that one record. A change of its shape is a new type, as the
//! upstream `.v1` suffix keeps an older copy from reading a newer record.

use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::{Arc, OnceLock};

use super::access::HelperAccess;
use super::approval_cache::{ApprovalCache, create_approval_cache};

/// One process's keychain state.
pub struct KeychainProcessState {
    /// The queue every keychain call goes through (#11262 design 3.2 step 2).
    pub secrets_queue: Arc<Mutex<()>>,
    pub approval_cache: OnceLock<ApprovalCache>,
    /// Candidates an entry point with its own layout (the compiled binary, the desktop runtime)
    /// registers before the bundle and machine candidates are tried.
    pub entry_candidates: Mutex<Vec<String>>,
    /// One resolution per process, shared by every store.
    pub helper_access: Mutex<Option<Arc<HelperAccess>>>,
    /// The prompt locks this process holds, checked and reserved without a yield in between.
    pub held_prompt_locks: Mutex<HashSet<String>>,
    /// At most one hand-off attempt per process.
    pub hand_off: Mutex<Option<Arc<HandOffState>>>,
}

/// A completed hand-off attempt, remembered for the life of the process. Upstream keeps the
/// `Promise` itself; the answer is what every later caller awaits.
pub struct HandOffState {
    pub attempted: bool,
    pub ran: bool,
}

/// The one record of this process.
pub fn keychain_process_state() -> &'static KeychainProcessState {
    static STATE: OnceLock<KeychainProcessState> = OnceLock::new();
    STATE.get_or_init(|| KeychainProcessState {
        secrets_queue: Arc::new(Mutex::new(())),
        approval_cache: OnceLock::new(),
        entry_candidates: Mutex::new(Vec::new()),
        helper_access: Mutex::new(None),
        held_prompt_locks: Mutex::new(HashSet::new()),
        hand_off: Mutex::new(None),
    })
}

/// The process approval cache: the validated answer, the one in-flight `approve`, and a
/// remembered "Deny" that only background paths honor (design 3.2 step 3).
pub fn process_approval_cache() -> &'static ApprovalCache {
    keychain_process_state()
        .approval_cache
        .get_or_init(create_approval_cache)
}
