//! omo `packages/account-core/src/linux-store-route.ts`: where the shared Linux sign-in lives (#7185b).
//!
//! The Secret Service whenever one exists, the private state file only when none is on the session bus.
//! A probe that cannot answer or finds a locked keyring keeps an existing file in use.
//! Once the Secret Service answers unlocked, a state file moves into it, only over an empty slot or an
//! older copy of the same sign-in, and is deleted only after the keyring returned exactly what was
//! written. "No Secret Service" is per process (cron, `su`, `ssh` with no session bus), so a file can
//! hold a sign-in written beside one the keyring already holds: that keyring sign-in is never replaced.

use crate::secret_service_lock::SecretServiceLockState;
use crate::state_file_store::StateFileStore;

/// What the keyring holds next to a state file: nothing, the same sign-in with a token no fresher than
/// the file's (`Older`), the same sign-in with a fresher token (`Newer`), or another (or unreadable)
/// sign-in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyringRelation {
    Empty,
    Older,
    Newer,
    Other,
}

/// Where the sign-in ended up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialStorage {
    Keyring,
    File,
}

/// The keyring side of the route. The OS store, the approval deadline and the keychain helper live
/// behind it (`keystore.ts`), so the route only ever sees these five answers.
pub trait LinuxKeyring {
    type Value;

    fn read(&self) -> Result<Option<Self::Value>, String>;
    fn read_authoritative(&self) -> Result<Option<Self::Value>, String>;
    fn write(&self, value: &Self::Value) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
    /// Throws for a locked keyring, which never falls back to the file.
    fn probe(&self) -> Result<SecretServiceLockState, String>;
    fn relation(&self, text: &str) -> Result<KeyringRelation, String>;
    /// Writes the stored text to the keyring and reads it back; an error keeps the file.
    fn move_to_keyring(&self, text: &str) -> Result<(), String>;
}

/// The route's two stores and the once-per-process notices it owes the person.
pub struct LinuxStoreRoute<K: LinuxKeyring> {
    keyring: K,
    file: StateFileStore<K::Value>,
    storage: CredentialStorage,
    libsecret_noticed: bool,
    kept_noticed: bool,
}

impl<K: LinuxKeyring> LinuxStoreRoute<K> {
    #[must_use]
    pub fn new(keyring: K, file: StateFileStore<K::Value>) -> Self {
        Self {
            keyring,
            file,
            storage: CredentialStorage::Keyring,
            libsecret_noticed: false,
            kept_noticed: false,
        }
    }

    #[must_use]
    pub const fn storage(&self) -> CredentialStorage {
        self.storage
    }

    #[must_use]
    pub fn file(&self) -> &StateFileStore<K::Value> {
        &self.file
    }

    #[must_use]
    pub fn keyring(&self) -> &K {
        &self.keyring
    }

    /// The probe's answer. Upstream's probe only ever answers a state, so a keyring that throws here is
    /// read as `Unknown`: a keyring that could not be asked must never take a readable state file away
    /// (#226 review).
    fn answer(&self) -> SecretServiceLockState {
        self.keyring
            .probe()
            .unwrap_or(SecretServiceLockState::Unknown)
    }

    fn choose(&mut self, notice: &mut dyn FnMut(&str)) -> Result<CredentialStorage, String> {
        let answer = self.answer();
        if answer == SecretServiceLockState::Absent {
            return Ok(CredentialStorage::File);
        }
        if self.file.present() {
            if matches!(
                answer,
                SecretServiceLockState::Unknown | SecretServiceLockState::Locked
            ) {
                return Ok(CredentialStorage::File);
            }
            // A migration that failed leaves the file as it was, and the file is still this context's
            // sign-in: the operation goes on from it rather than ending in an error (#226 review).
            if self.migrate(notice).is_err() {
                return Ok(CredentialStorage::File);
            }
            return Ok(CredentialStorage::Keyring);
        }
        if answer == SecretServiceLockState::Unknown && !self.libsecret_noticed {
            self.libsecret_noticed = true;
            notice(LIBSECRET_NOTICE);
        }
        Ok(CredentialStorage::Keyring)
    }

    /// The file moves into the keyring only over an empty slot or an older copy of the same sign-in.
    fn migrate(&mut self, notice: &mut dyn FnMut(&str)) -> Result<(), String> {
        let text = match self.file.text() {
            Ok(Some(text)) => text,
            Ok(None) => return Ok(()),
            Err(error) => return Err(error.to_string()),
        };
        match self.keyring.relation(&text)? {
            KeyringRelation::Empty | KeyringRelation::Older => {
                self.keyring.move_to_keyring(&text)?;
                self.file.clear().map_err(|error| error.to_string())
            }
            relation => {
                if self.kept_noticed {
                    return Ok(());
                }
                self.kept_noticed = true;
                let held = if relation == KeyringRelation::Newer {
                    "a newer copy of this"
                } else {
                    "another"
                };
                notice(&format!(
                    "omo: the keyring already holds {held} OmO sign-in, which stays in use; the private sign-in file in {} is left as it is.",
                    self.file.directory().display()
                ));
                Ok(())
            }
        }
    }

    /// Picks the store this operation uses and records it as `storage`.
    fn target(&mut self, notice: &mut dyn FnMut(&str)) -> Result<CredentialStorage, String> {
        let chosen = self.choose(notice)?;
        self.storage = chosen;
        Ok(chosen)
    }

    pub fn read(&mut self, notice: &mut dyn FnMut(&str)) -> Result<Option<K::Value>, String> {
        match self.target(notice)? {
            CredentialStorage::File => self.file.read().map_err(|error| error.to_string()),
            CredentialStorage::Keyring => self.keyring.read(),
        }
    }

    pub fn read_authoritative(
        &mut self,
        notice: &mut dyn FnMut(&str),
    ) -> Result<Option<K::Value>, String> {
        match self.target(notice)? {
            CredentialStorage::File => self.file.read().map_err(|error| error.to_string()),
            CredentialStorage::Keyring => self.keyring.read_authoritative(),
        }
    }

    pub fn write(&mut self, value: &K::Value, notice: &mut dyn FnMut(&str)) -> Result<(), String> {
        match self.target(notice)? {
            CredentialStorage::File => {
                notice(&format!(
                    "omo: No keyring is running; OmO keeps this sign-in in a private file in {}, readable only by you. Start a keyring to keep it there instead.",
                    self.file.directory().display()
                ));
                self.file.write(value).map_err(|error| error.to_string())
            }
            CredentialStorage::Keyring => self.keyring.write(value),
        }
    }

    /// A sign-out removes the sign-in this context uses. The file goes with a keyring item only when the
    /// keyring is empty or holds that same sign-in; another sign-in in the file is not this context's to
    /// remove.
    pub fn clear(&mut self) -> Result<(), String> {
        let answer = self.answer();
        let present = self.file.present();
        self.storage = if answer == SecretServiceLockState::Absent
            || (matches!(
                answer,
                SecretServiceLockState::Unknown | SecretServiceLockState::Locked
            ) && present)
        {
            CredentialStorage::File
        } else {
            CredentialStorage::Keyring
        };
        if self.storage == CredentialStorage::File {
            return self.file.clear().map_err(|error| error.to_string());
        }
        if present {
            match self.file.text() {
                Ok(Some(text)) => {
                    // A keyring that cannot answer holds no proof this file is a copy of its item, so the
                    // file is left as it is; that never blocks the sign-out (#226 review).
                    let relation = self
                        .keyring
                        .relation(&text)
                        .unwrap_or(KeyringRelation::Other);
                    if relation != KeyringRelation::Other {
                        self.file.clear().map_err(|error| error.to_string())?;
                    }
                }
                Ok(None) => {}
                // A file that refuses to be read is not this context's to delete either: it stays, and
                // the sign-out goes on to the keyring item (#226 review).
                Err(_) => {}
            }
        }
        self.keyring.clear()
    }
}

/// Shown once per process when the lock probe answered `Unknown`: the store then asks libsecret, as it
/// did before the probe existed, so sign-in never depends on gdbus.
pub const LIBSECRET_NOTICE: &str = "omo: could not check whether the keyring is locked (gdbus or the Secret Service did not answer); using libsecret directly.";
