use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use account_core::credential_owner::CredentialOwner;
use account_core::session::{BeforeKeysDiscarded, DiscardCause, DiscardedCredential};
use account_core::sync_pin_retire::{SyncPinRetire, retire_sync_pin_on_discard};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use sha2::{Digest, Sha256};
use tempfile::TempDir;

const ACCOUNT: &str = "account-r-b7";

fn key_of(account: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(account.as_bytes()))
}

struct Home {
    dir: TempDir,
    logs: Arc<Mutex<Vec<String>>>,
}

impl Home {
    fn new() -> Self {
        Self {
            dir: TempDir::new().expect("temporary home"),
            logs: Arc::default(),
        }
    }

    fn pin_dir(&self) -> PathBuf {
        self.dir.path().join("sync-device")
    }

    fn pinned(&self) -> &Self {
        let live = self.pin_dir().join("trust-anchor").join(key_of(ACCOUNT));
        fs::create_dir_all(&live).expect("pin directory");
        fs::write(live.join("pin.json"), "{}\n").expect("pin file");
        self
    }

    fn hook_at(&self, pin_dir: PathBuf) -> SyncPinRetire {
        let logs = Arc::clone(&self.logs);
        retire_sync_pin_on_discard(
            move || pin_dir.clone(),
            move |line| logs.lock().expect("logs").push(line.to_string()),
        )
    }

    fn hook(&self) -> SyncPinRetire {
        self.hook_at(self.pin_dir())
    }

    fn logs(&self) -> Vec<String> {
        self.logs.lock().expect("logs").clone()
    }

    fn pins(&self) -> (usize, usize) {
        let names = names_under(&self.pin_dir().join("trust-anchor"));
        let key = key_of(ACCOUNT);
        let live = names.iter().filter(|name| **name == key).count();
        let retired = names
            .iter()
            .filter(|name| name.starts_with(&format!("{key}.retired-")))
            .count();
        (live, retired)
    }
}

fn names_under(directory: &Path) -> Vec<String> {
    fs::read_dir(directory)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

fn credential(account: Option<&str>, owner: Option<&str>) -> DiscardedCredential {
    DiscardedCredential::Credential {
        device_id: "device-1".to_string(),
        account_id: account.map(str::to_string),
        owner: owner.map(|account| CredentialOwner {
            account_id: account.to_string(),
            device_id: "device-1".to_string(),
            family_id: "family-1".to_string(),
            generation: 1,
            owner_handle: "handle-1".to_string(),
        }),
        cause: DiscardCause::Logout,
    }
}

#[test]
fn a_discarded_principal_retires_the_pin_of_the_account_it_names() {
    let home = Home::new();
    home.pinned()
        .hook()
        .discarded(&credential(Some(ACCOUNT), None));
    assert_eq!(home.pins(), (0, 1));
    assert!(home.logs().is_empty());
}

#[test]
fn a_credential_that_names_its_account_only_in_its_owner_record_retires_that_pin() {
    let home = Home::new();
    home.pinned()
        .hook()
        .discarded(&credential(None, Some(ACCOUNT)));
    assert_eq!(home.pins(), (0, 1));
}

#[test]
fn the_owner_record_names_the_account_before_the_stamped_account_id() {
    let home = Home::new();
    home.pinned()
        .hook()
        .discarded(&credential(Some("another-account"), Some(ACCOUNT)));
    assert_eq!(home.pins(), (0, 1));
}

#[test]
fn retiring_an_account_that_holds_no_pin_is_silent() {
    let home = Home::new();
    home.hook().discarded(&credential(Some(ACCOUNT), None));
    assert_eq!(home.pins(), (0, 0));
    assert!(home.logs().is_empty());
}

#[test]
fn another_accounts_pin_is_kept() {
    let home = Home::new();
    home.pinned()
        .hook()
        .discarded(&credential(Some("account-someone-else"), None));
    assert_eq!(home.pins(), (1, 0));
    assert!(home.logs().is_empty());
}

#[test]
fn an_unreadable_item_keeps_the_live_pin_and_logs_one_line() {
    let home = Home::new();
    home.pinned()
        .hook()
        .discarded(&DiscardedCredential::Unreadable);
    assert_eq!(home.pins(), (1, 0));
    assert_eq!(
        home.logs(),
        vec![
            "memory sync: a stored sign-in could not be read when its keys were discarded; its sync pin was left in place"
                .to_string()
        ]
    );
}

#[test]
fn an_unreadable_item_with_no_live_pin_logs_nothing() {
    let home = Home::new();
    home.hook().discarded(&DiscardedCredential::Unreadable);
    assert!(home.logs().is_empty());
}

#[test]
fn a_sign_in_that_names_no_account_and_no_pin_to_retire_is_silent() {
    let home = Home::new();
    home.pinned()
        .hook_at(home.dir.path().join("elsewhere"))
        .discarded(&credential(None, None));
    assert!(home.logs().is_empty());
    assert_eq!(home.pins(), (1, 0));
}

#[test]
fn a_sign_in_that_names_no_account_with_a_live_pin_keeps_it_and_names_the_retire_command() {
    let home = Home::new();
    home.pinned().hook().discarded(&credential(None, None));
    assert_eq!(home.pins(), (1, 0));
    let logs = home.logs();
    assert_eq!(logs.len(), 1);
    assert!(logs[0].contains("omo account retire-sync --account <id>"));
    assert!(logs[0].contains("such as the desktop's"));
}

#[test]
fn only_a_live_pin_makes_the_hook_want_the_account() {
    let home = Home::new();
    let hook = home.hook();
    assert!(!hook.wants_account());
    home.pinned();
    assert!(hook.wants_account());
    hook.discarded(&credential(Some(ACCOUNT), None));
    assert!(!hook.wants_account());
}

#[test]
fn a_retired_pin_alone_is_not_a_live_pin() {
    let home = Home::new();
    let retired = home
        .pin_dir()
        .join("trust-anchor")
        .join(format!("{}.retired-1-ab", key_of(ACCOUNT)));
    fs::create_dir_all(retired).expect("retired pin");
    assert!(!home.hook().wants_account());
}

#[cfg(unix)]
#[test]
fn a_pin_that_cannot_be_retired_is_left_in_place_and_logged_without_failing() {
    let home = Home::new();
    fs::create_dir_all(home.pin_dir()).expect("pin dir");
    fs::write(home.pin_dir().join("trust-anchor"), "not a directory").expect("blocking file");
    home.hook().discarded(&credential(Some(ACCOUNT), None));
    assert_eq!(
        home.logs(),
        vec![
            "memory sync: the sync pin could not be retired (ENOTDIR); it was left in place"
                .to_string()
        ]
    );
}
