//! omo `packages/account-core/src/keychain-helper/process-state.ts`.

use std::collections::HashSet;
use std::error::Error;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock};

use tokio::sync::watch;

use super::approval_cache::ApprovalCache;
use super::client::{HelperCall, HelperError, HelperLease, HelperReply};

pub type InteractionSwitch = Arc<dyn Fn(bool) + Send + Sync>;
pub type SharedError = Arc<dyn Error + Send + Sync>;
pub type SharedResult<T> = watch::Receiver<Option<Result<T, SharedError>>>;
pub type HelperRouteFuture<'a> =
    Pin<Box<dyn Future<Output = Result<HelperReply, HelperError>> + Send + 'a>>;

pub trait HelperRoute: Send + Sync {
    fn call(&self, call: HelperCall, lease: Option<Arc<dyn HelperLease>>) -> HelperRouteFuture<'_>;
}

pub struct KeychainProcessState {
    pub secrets_queue: tokio::sync::Mutex<()>,
    pub interaction_switch: OnceLock<Option<InteractionSwitch>>,
    pub approval_cache: Arc<ApprovalCache>,
    pub entry_candidates: Mutex<Vec<String>>,
    pub helper_access: Mutex<Option<SharedResult<Arc<dyn HelperRoute>>>>,
    pub held_prompt_locks: Mutex<HashSet<PathBuf>>,
    pub hand_off: Mutex<Option<SharedResult<bool>>>,
}

impl Default for KeychainProcessState {
    fn default() -> Self {
        Self {
            secrets_queue: tokio::sync::Mutex::new(()),
            interaction_switch: OnceLock::new(),
            approval_cache: Arc::new(ApprovalCache::default()),
            entry_candidates: Mutex::new(Vec::new()),
            helper_access: Mutex::new(None),
            held_prompt_locks: Mutex::new(HashSet::new()),
            hand_off: Mutex::new(None),
        }
    }
}

pub fn keychain_process_state() -> &'static KeychainProcessState {
    static STATE: OnceLock<KeychainProcessState> = OnceLock::new();
    STATE.get_or_init(KeychainProcessState::default)
}
