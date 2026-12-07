//! omo packages/account-core/src/keychain-helper/dedicated-store.ts: OmO's own keychain for a Mac
//! whose login keychain stays locked (#13116, opt-in, design r2).
//!
//! The helper owns the files; this side only reads whether the store is active, from the same
//! password-database home the helper uses.

use std::path::{Path, PathBuf};

use super::client::HelperReply;

/// "Library/Application Support/OmO/credential-keychain" under the user's home.
const DEDICATED_STORE_DIRECTORY: [&str; 3] = ["Library", "Application Support", "OmO"];
const DEDICATED_STORE_LEAF: &str = "credential-keychain";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DedicatedStoreState {
    Absent,
    Inactive,
    Active,
}

/// The user's home directory, as upstream's `userInfo().homedir` answers it.
#[must_use]
pub fn account_home_directory() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// `join(home, "Library", "Application Support", "OmO", "credential-keychain")`.
#[must_use]
pub fn dedicated_store_root(home: &str) -> PathBuf {
    let mut path = PathBuf::from(home);
    for part in DEDICATED_STORE_DIRECTORY {
        path.push(part);
    }
    path.push(DEDICATED_STORE_LEAF);
    path
}

fn exists(path: &Path) -> bool {
    path.symlink_metadata().is_ok()
}

#[must_use]
pub fn dedicated_store_state(home: &str) -> DedicatedStoreState {
    let root = dedicated_store_root(home);
    if !exists(&root) {
        return DedicatedStoreState::Absent;
    }
    if exists(&root.join("active")) {
        DedicatedStoreState::Active
    } else {
        DedicatedStoreState::Inactive
    }
}

fn refusal_message(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "store-required" => {
            "OmO's own keychain was turned on while this command was running. Run the command again; if this keeps happening, update omo and the OmO desktop app."
        }
        "store-inactive" => {
            "OmO's own keychain was turned off while omo was using it. Run the command again."
        }
        "home" => {
            "OmO's own keychain is used only when HOME is the home directory the user database lists for your account. Run omo without changing HOME, or check that your account has a home directory."
        }
        "active" => "OmO's own keychain is still active. Run omo account store disable first.",
        "not-empty" => {
            "OmO's own keychain still holds a sign-in. Run omo account store disable to move it back, or omo logout first."
        }
        _ => return None,
    })
}

/// A refusal from the dedicated store, or an older helper refusing the store field (it predates
/// #13116), as the one sentence the user acts on; `None` for any other reply.
#[must_use]
pub fn dedicated_store_refusal(reply: &HelperReply, home: &str) -> Option<String> {
    if reply.error == Some(super::client::HelperError::Refused)
        && reply.reason.as_deref() == Some("unknown-key")
    {
        return Some(
            "OmO's keychain helper on this Mac is older than this omo and cannot use OmO's own keychain. Update omo, then try again.".to_string(),
        );
    }
    if reply.error != Some(super::client::HelperError::StoreRefused) {
        return None;
    }
    let reason = reply.reason.as_deref().unwrap_or("unknown");
    Some(refusal_message(reason).map_or_else(
        || {
            format!(
                "OmO's own keychain at {} was refused ({reason}). Check that the folder and its files belong to you and are private (0700 folder, 0600 files); omo never repairs them or falls back to the login keychain.",
                dedicated_store_root(home).display()
            )
        },
        str::to_string,
    ))
}
