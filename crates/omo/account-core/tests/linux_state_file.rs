//! `state-file-store.ts`, `linux-store-route.ts` and `secret-service-lock.ts`: the Linux sign-in with
//! no Secret Service, where it lives, and what the file refuses to be.
#![cfg(unix)]

use std::path::Path;

use account_core::linux_store_route::{
    CredentialStorage, KeyringRelation, LIBSECRET_NOTICE, LinuxKeyring, LinuxStoreRoute,
};
use account_core::protocol::SignInError;
use account_core::secret_service_lock::{
    SecretServiceLockState, classify_probe_failure, parse_locked_reply,
};
use account_core::state_file_store::{
    StateFileCodec, StateFileRefusal, StateFileStore, StateFileStoreOptions,
    create_state_file_store, current_uid, file_refusal, refusal_message, state_file_directory,
    write_state_file,
};
/// A sign-in as the state file keeps it: an access token and the device it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SignIn {
    token: String,
    issued: u64,
}

fn parse_sign_in(text: &str) -> SignIn {
    let value: serde_json::Value = serde_json::from_str(text).unwrap_or_default();
    SignIn {
        token: value["token"].as_str().unwrap_or_default().to_string(),
        issued: value["issued"].as_u64().unwrap_or_default(),
    }
}

fn serialize_sign_in(value: &SignIn) -> String {
    serde_json::json!({ "token": value.token, "issued": value.issued }).to_string()
}

/// Keeps the generation a stored file already carries, which is what `amend` is for upstream: a write
/// over an existing file must not reset it.
fn amend_generation(previous: Option<&str>, value: &SignIn) -> SignIn {
    let issued = previous
        .map(parse_sign_in)
        .map_or(value.issued, |stored| stored.issued.max(value.issued));
    SignIn {
        token: value.token.clone(),
        issued,
    }
}

fn codec() -> StateFileCodec<SignIn> {
    StateFileCodec {
        parse: parse_sign_in,
        serialize: serialize_sign_in,
        amend: None,
    }
}

fn store(home: &Path, name: &str, codec: StateFileCodec<SignIn>) -> StateFileStore<SignIn> {
    create_state_file_store(StateFileStoreOptions {
        api: "https://accounts.example.com".to_string(),
        name: name.to_string(),
        home: Some(home.to_string_lossy().into_owned()),
        codec,
        failure: Box::new(|message| SignInError::new(message, false)),
        log: Some(Box::new(|_| {})),
    })
}

fn sign_in(token: &str, issued: u64) -> SignIn {
    SignIn {
        token: token.to_string(),
        issued,
    }
}

#[test]
fn a_state_file_round_trips_and_reads_as_signed_out_without_one() {
    let home = tempfile::tempdir().expect("tempdir");
    let store = store(home.path(), "default.json", codec());
    assert_eq!(store.read().expect("empty read"), None);
    assert!(!store.present());
    store.write(&sign_in("first", 1)).expect("write");
    assert!(store.present());
    assert_eq!(
        store.read().expect("read").expect("present"),
        sign_in("first", 1)
    );
    store.write(&sign_in("second", 2)).expect("write again");
    assert_eq!(
        store.read().expect("read").expect("present"),
        sign_in("second", 2)
    );
    store.clear().expect("clear");
    assert_eq!(store.read().expect("cleared read"), None);
    store.clear().expect("clearing twice is fine");
}

#[test]
fn the_stored_file_and_its_directory_are_private_to_this_user() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("tempdir");
    let store = store(home.path(), "default.json", codec());
    store.write(&sign_in("secret", 1)).expect("write");
    let dir = state_file_directory(&home.path().to_string_lossy());
    assert_eq!(
        dir.file_name().and_then(|name| name.to_str()),
        Some("account-state")
    );
    let dir_mode = std::fs::metadata(&dir).expect("dir").permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "the directory is 0700 whatever the umask");
    let file_mode = std::fs::metadata(dir.join("default.json"))
        .expect("file")
        .permissions()
        .mode()
        & 0o777;
    assert_eq!(file_mode, 0o600, "the file is 0600 whatever the umask");
}

#[test]
fn a_file_another_user_can_read_is_refused_and_never_used() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("tempdir");
    let store = store(home.path(), "default.json", codec());
    store.write(&sign_in("secret", 1)).expect("write");
    let path = state_file_directory(&home.path().to_string_lossy()).join("default.json");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("widen");
    // The credential is not used; the machine reads as signed out rather than failing the sign-in.
    assert_eq!(store.read().expect("read"), None);
    assert_eq!(
        file_refusal(true, Some(process_uid()), 0o644, process_uid()),
        Some(StateFileRefusal::Open)
    );
}

#[test]
fn a_world_open_directory_is_refused_rather_than_written_into() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("tempdir");
    let dir = state_file_directory(&home.path().to_string_lossy());
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("widen");
    let store = store(home.path(), "default.json", codec());
    assert_eq!(store.read().expect("read"), None);
    let refused = store.write(&sign_in("secret", 1)).expect_err("refused");
    assert!(
        refused
            .message
            .contains("the private sign-in file was refused (dir-open)"),
        "{}",
        refused.message
    );
    assert!(!dir.join("default.json").exists());
}

#[test]
fn a_symlink_in_the_files_place_is_refused_and_never_followed() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("tempdir");
    let dir = state_file_directory(&home.path().to_string_lossy());
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("private");
    let target = home.path().join("elsewhere.json");
    std::fs::write(&target, serialize_sign_in(&sign_in("not ours", 9))).expect("target");
    std::os::unix::fs::symlink(&target, dir.join("default.json")).expect("symlink");
    let store = store(home.path(), "default.json", codec());
    assert_eq!(
        store.read().expect("read"),
        None,
        "a symlink is not followed"
    );
    store.clear().expect("clear");
    assert!(target.exists(), "the target was never touched");
}

#[test]
fn another_writers_temporary_file_is_not_removed() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("tempdir");
    let dir = state_file_directory(&home.path().to_string_lossy());
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("private");
    let leftover = dir.join(".default.json.deadbeef.tmp");
    std::fs::write(&leftover, "half a credential").expect("leftover");
    let store = store(home.path(), "default.json", codec());
    store.write(&sign_in("fresh", 1)).expect("write");
    assert!(leftover.exists(), "another writer may still own this file");
    assert_eq!(
        store.read().expect("read").expect("present"),
        sign_in("fresh", 1)
    );
    store.clear().expect("clear");
    assert!(
        leftover.exists(),
        "clear must not remove another writer's file"
    );
}

#[test]
fn an_amend_keeps_the_generation_the_stored_file_carries() {
    let home = tempfile::tempdir().expect("tempdir");
    let store = store(
        home.path(),
        "default.json",
        StateFileCodec {
            parse: parse_sign_in,
            serialize: serialize_sign_in,
            amend: Some(amend_generation),
        },
    );
    store.write(&sign_in("first", 7)).expect("write");
    store
        .write(&sign_in("second", 3))
        .expect("write older generation");
    assert_eq!(
        store.read().expect("read").expect("present"),
        sign_in("second", 7),
        "a write over the file keeps the higher generation"
    );
}

#[test]
fn the_lock_probe_reads_gdbus_answers_and_never_mistakes_a_refusal_for_no_keyring() {
    assert_eq!(
        parse_locked_reply("(<true>,)\n"),
        Some(SecretServiceLockState::Locked)
    );
    assert_eq!(
        parse_locked_reply("(<false>,)"),
        Some(SecretServiceLockState::Unlocked)
    );
    assert_eq!(parse_locked_reply("(no reply)"), None);
    assert_eq!(parse_locked_reply(""), None);
    // No session bus at all, and a bus where nothing owns the Secret Service name, are the two answers
    // that send the sign-in to the file.
    assert_eq!(
        classify_probe_failure("Error connecting: Could not connect: No such file or directory"),
        SecretServiceLockState::Absent
    );
    assert_eq!(
        classify_probe_failure("Error connecting: Cannot autolaunch D-Bus without X11 $DISPLAY"),
        SecretServiceLockState::Absent
    );
    assert_eq!(
        classify_probe_failure(
            "Error: GDBus.Error:org.freedesktop.DBus.Error.ServiceUnknown: \
             The name org.freedesktop.secrets was not provided by any .service files"
        ),
        SecretServiceLockState::Absent
    );
    // A bus that refuses this process, or a probe that simply failed, proves nothing and must not
    // bypass a keyring that may hold the sign-in.
    assert_eq!(
        classify_probe_failure("Error connecting: Could not connect: Permission denied"),
        SecretServiceLockState::Unknown
    );
    assert_eq!(
        classify_probe_failure("Error: Timeout was reached"),
        SecretServiceLockState::Unknown
    );
    assert_eq!(classify_probe_failure(""), SecretServiceLockState::Unknown);
}

/// A keyring that answers whatever a case needs, so the route's choices are what the test reads.
struct FakeKeyring {
    state: SecretServiceLockState,
    held: std::cell::RefCell<Option<SignIn>>,
    relation: KeyringRelation,
    writes: std::cell::RefCell<Vec<SignIn>>,
    cleared: std::cell::Cell<bool>,
    /// A keyring that fails to answer, as an OS store does when its own call errors.
    faults: std::cell::Cell<KeyringFaults>,
}

#[derive(Debug, Clone, Copy, Default)]
struct KeyringFaults {
    probe: bool,
    relation: bool,
}

impl FakeKeyring {
    fn new(state: SecretServiceLockState, relation: KeyringRelation) -> Self {
        Self {
            state,
            held: std::cell::RefCell::new(None),
            relation,
            writes: std::cell::RefCell::new(Vec::new()),
            cleared: std::cell::Cell::new(false),
            faults: std::cell::Cell::new(KeyringFaults::default()),
        }
    }

    fn failing(self, faults: KeyringFaults) -> Self {
        self.faults.set(faults);
        self
    }
}

impl LinuxKeyring for FakeKeyring {
    type Value = SignIn;

    fn read(&self) -> Result<Option<Self::Value>, String> {
        Ok(self.held.borrow().clone())
    }

    fn read_authoritative(&self) -> Result<Option<Self::Value>, String> {
        Ok(self.held.borrow().clone())
    }

    fn write(&self, value: &Self::Value) -> Result<(), String> {
        *self.held.borrow_mut() = Some(value.clone());
        self.writes.borrow_mut().push(value.clone());
        Ok(())
    }

    fn clear(&self) -> Result<(), String> {
        *self.held.borrow_mut() = None;
        self.cleared.set(true);
        Ok(())
    }

    fn probe(&self) -> Result<SecretServiceLockState, String> {
        if self.faults.get().probe {
            return Err("the Secret Service did not answer".to_string());
        }
        Ok(self.state)
    }

    fn relation(&self, _text: &str) -> Result<KeyringRelation, String> {
        if self.faults.get().relation {
            return Err("the keyring item could not be read".to_string());
        }
        assert_ne!(self.state, SecretServiceLockState::Locked);
        Ok(self.relation)
    }

    /// The move is a write plus a read-back, which is what makes the file safe to delete.
    fn move_to_keyring(&self, text: &str) -> Result<(), String> {
        let moved = parse_sign_in(text);
        *self.held.borrow_mut() = Some(moved.clone());
        self.writes.borrow_mut().push(moved);
        Ok(())
    }
}

fn route(home: &Path, keyring: FakeKeyring) -> LinuxStoreRoute<FakeKeyring> {
    LinuxStoreRoute::new(keyring, store(home, "default.json", codec()))
}

fn no_notice() -> impl FnMut(&str) {
    |_| {}
}

#[test]
fn no_secret_service_sends_the_sign_in_to_the_private_file() {
    let home = tempfile::tempdir().expect("tempdir");
    let mut route = route(
        home.path(),
        FakeKeyring::new(SecretServiceLockState::Absent, KeyringRelation::Empty),
    );
    let mut notice = no_notice();
    route
        .write(&sign_in("file", 1), &mut notice)
        .expect("write");
    assert_eq!(route.storage(), CredentialStorage::File);
    assert_eq!(
        route.read(&mut notice).expect("read").expect("present"),
        sign_in("file", 1)
    );
    assert!(
        route.keyring().writes.borrow().is_empty(),
        "the keyring was never written"
    );
}

#[test]
fn a_state_file_moves_into_the_keyring_over_an_empty_slot_and_the_file_goes() {
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    file.write(&sign_in("from file", 4)).expect("file write");
    let mut route = LinuxStoreRoute::new(
        FakeKeyring::new(SecretServiceLockState::Unlocked, KeyringRelation::Empty),
        store(home.path(), "default.json", codec()),
    );
    let mut notice = no_notice();
    assert_eq!(
        route.read(&mut notice).expect("read").expect("present"),
        sign_in("from file", 4)
    );
    assert_eq!(route.storage(), CredentialStorage::Keyring);
    assert_eq!(
        route.keyring().writes.borrow().len(),
        1,
        "the file moved once"
    );
    assert!(!file.present(), "the file goes after the keyring took it");
}

#[test]
fn another_sign_in_already_in_the_keyring_is_never_replaced_by_the_file() {
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    file.write(&sign_in("from file", 4)).expect("file write");
    let mut route = LinuxStoreRoute::new(
        FakeKeyring::new(SecretServiceLockState::Unlocked, KeyringRelation::Newer),
        store(home.path(), "default.json", codec()),
    );
    let mut shown = Vec::new();
    let mut notice = |line: &str| shown.push(line.to_string());
    let _ = route.read(&mut notice).expect("read");
    assert!(
        route.keyring().writes.borrow().is_empty(),
        "a fresher keyring sign-in stays in use"
    );
    assert!(file.present(), "the file is left as it is");
    assert_eq!(shown.len(), 1, "the person is told once");
    assert!(shown[0].contains("a newer copy of this"), "{}", shown[0]);
}

#[test]
fn a_probe_that_cannot_answer_keeps_an_existing_file_in_use() {
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    file.write(&sign_in("from file", 4)).expect("file write");
    let mut route = LinuxStoreRoute::new(
        FakeKeyring::new(SecretServiceLockState::Unknown, KeyringRelation::Other),
        store(home.path(), "default.json", codec()),
    );
    let mut notice = no_notice();
    let _ = route.read(&mut notice).expect("read");
    assert_eq!(
        route.storage(),
        CredentialStorage::File,
        "an unknown answer never moves a file into a keyring that may be locked"
    );
    assert!(route.keyring().writes.borrow().is_empty());
}

#[test]
fn a_probe_that_cannot_answer_without_a_file_asks_libsecret_and_says_so_once() {
    let home = tempfile::tempdir().expect("tempdir");
    let mut route = route(
        home.path(),
        FakeKeyring::new(SecretServiceLockState::Unknown, KeyringRelation::Empty),
    );
    let mut shown = Vec::new();
    let mut notice = |line: &str| shown.push(line.to_string());
    let _ = route.read(&mut notice).expect("first read");
    let _ = route.read(&mut notice).expect("second read");
    assert_eq!(route.storage(), CredentialStorage::Keyring);
    assert_eq!(
        shown,
        vec![LIBSECRET_NOTICE.to_string()],
        "said once per process"
    );
}

#[test]
fn a_locked_keyring_is_never_a_fallback_to_the_file() {
    let home = tempfile::tempdir().expect("tempdir");
    let mut route = route(
        home.path(),
        FakeKeyring::new(SecretServiceLockState::Locked, KeyringRelation::Empty),
    );
    let mut notice = no_notice();
    route
        .write(&sign_in("keyring", 1), &mut notice)
        .expect("write");
    assert_eq!(
        route.storage(),
        CredentialStorage::Keyring,
        "a locked keyring takes no file fallback"
    );
    assert!(!route.file().present());
}

#[test]
fn a_locked_keyring_keeps_an_existing_file_without_migration() {
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    file.write(&sign_in("file", 4)).expect("file write");
    let mut route = route(
        home.path(),
        FakeKeyring::new(SecretServiceLockState::Locked, KeyringRelation::Empty),
    );
    assert_eq!(
        route.read(&mut no_notice()).expect("read"),
        Some(sign_in("file", 4))
    );
    assert_eq!(route.storage(), CredentialStorage::File);
    assert!(route.keyring().writes.borrow().is_empty());
    assert!(file.present());
    route.clear().expect("clear");
    assert!(!file.present());
    assert!(!route.keyring().cleared.get());
}

#[test]
fn a_sign_out_keeps_another_sign_ins_file_and_takes_the_keyring_item() {
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    let mut route = LinuxStoreRoute::new(
        FakeKeyring::new(SecretServiceLockState::Unlocked, KeyringRelation::Other),
        store(home.path(), "default.json", codec()),
    );
    file.write(&sign_in("another context", 9))
        .expect("file write");
    route.clear().expect("clear");
    assert!(
        file.present(),
        "the file holds a sign-in this context does not own"
    );
    assert!(route.keyring().cleared.get(), "the keyring item goes");
}

#[test]
fn a_probe_that_fails_keeps_an_existing_file_readable() {
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    file.write(&sign_in("from file", 4)).expect("file write");
    let mut route = LinuxStoreRoute::new(
        FakeKeyring::new(SecretServiceLockState::Unlocked, KeyringRelation::Empty).failing(
            KeyringFaults {
                probe: true,
                relation: false,
            },
        ),
        store(home.path(), "default.json", codec()),
    );
    // A keyring that cannot answer must not take the file's sign-in away: the file is what signs in.
    assert_eq!(
        route.read(&mut no_notice()).expect("read").as_ref(),
        Some(&sign_in("from file", 4))
    );
    assert_eq!(route.storage(), CredentialStorage::File);
    assert!(route.keyring().writes.borrow().is_empty());
}

#[test]
fn a_failed_migration_keeps_the_file_readable() {
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    file.write(&sign_in("from file", 4)).expect("file write");
    let mut route = LinuxStoreRoute::new(
        FakeKeyring::new(SecretServiceLockState::Unlocked, KeyringRelation::Empty).failing(
            KeyringFaults {
                probe: false,
                relation: true,
            },
        ),
        store(home.path(), "default.json", codec()),
    );
    // The move could not be judged, so the file stays and remains this context's sign-in.
    assert_eq!(
        route.read(&mut no_notice()).expect("read").as_ref(),
        Some(&sign_in("from file", 4))
    );
    assert_eq!(route.storage(), CredentialStorage::File);
    assert!(file.present(), "the file is left as it is");
    assert!(route.keyring().writes.borrow().is_empty());
}

#[test]
fn a_sign_out_is_not_blocked_by_a_keyring_that_cannot_answer_the_relation() {
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    file.write(&sign_in("from file", 4)).expect("file write");
    let mut route = LinuxStoreRoute::new(
        FakeKeyring::new(SecretServiceLockState::Unlocked, KeyringRelation::Empty).failing(
            KeyringFaults {
                probe: false,
                relation: true,
            },
        ),
        store(home.path(), "default.json", codec()),
    );
    route
        .clear()
        .expect("a sign-out that cannot compare still signs out");
    assert!(route.keyring().cleared.get(), "the keyring item goes");
    assert!(
        file.present(),
        "a file the keyring could not be compared with is left alone"
    );
}

#[test]
fn a_sign_out_is_not_blocked_by_a_file_that_refuses_to_be_read() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("tempdir");
    let file = store(home.path(), "default.json", codec());
    file.write(&sign_in("from file", 4)).expect("file write");
    let path = state_file_directory(&home.path().to_string_lossy()).join("default.json");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).expect("chmod");
    let mut route = route(
        home.path(),
        FakeKeyring::new(SecretServiceLockState::Unlocked, KeyringRelation::Other),
    );
    route
        .clear()
        .expect("a sign-out is never held back by the file");
    assert!(route.keyring().cleared.get(), "the keyring item still goes");
    assert!(path.exists(), "a refused file is not deleted by a sign-out");
}

#[test]
fn writing_a_refusal_sentence_matches_the_upstream_code() {
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(StateFileRefusal::Open.code(), "open");
    assert_eq!(
        refusal_message(StateFileRefusal::Symlink),
        "the private sign-in file was refused (symlink)"
    );
    let home = tempfile::tempdir().expect("tempdir");
    let dir = state_file_directory(&home.path().to_string_lossy());
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).expect("private");
    std::fs::write(dir.join("default.json"), "text").expect("seed");
    assert!(write_state_file(&dir, "default.json", "again", current_uid()).is_ok());
}

fn process_uid() -> u32 {
    current_uid()
}
