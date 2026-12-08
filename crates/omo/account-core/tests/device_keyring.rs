use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use account_core::keyring::device_keyring::{
    DeviceKeysError, initialize_device_keyring, load_device_keyring,
};
use account_core::keyring::keystore::{
    KeyStore, KeyStoreError, OsKeyStoreOptions, SecretCommandResult, create_os_key_store,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use memory_core::sync::keyring_port::DeviceKeyring;
use regex::Regex;
use serde_json::Value;

#[derive(Default)]
struct MemoryStore {
    value: Mutex<Option<String>>,
    writes: AtomicUsize,
    fail_read: AtomicBool,
    fail_write: AtomicBool,
}

impl MemoryStore {
    fn holding(value: &str) -> Self {
        let store = Self::default();
        *store.value.lock().expect("value") = Some(value.to_owned());
        store
    }

    fn stored(&self) -> Option<String> {
        self.value.lock().expect("value").clone()
    }
}

impl KeyStore for MemoryStore {
    fn read(&self) -> Result<Option<String>, KeyStoreError> {
        if self.fail_read.load(Ordering::SeqCst) {
            return Err(KeyStoreError::new("synthetic read refusal"));
        }
        Ok(self.stored())
    }

    fn write(&self, value: &str) -> Result<(), KeyStoreError> {
        if self.fail_write.load(Ordering::SeqCst) {
            return Err(KeyStoreError::new("synthetic write refusal"));
        }
        self.writes.fetch_add(1, Ordering::SeqCst);
        *self.value.lock().expect("value") = Some(value.to_owned());
        Ok(())
    }
}

fn record_of(store: &MemoryStore) -> Value {
    serde_json::from_str(&store.stored().expect("a stored record")).expect("JSON record")
}

#[test]
fn initialize_stores_one_record_and_returns_the_keyring_it_describes() {
    let store = MemoryStore::default();
    let keyring = initialize_device_keyring(&store).expect("initialize");
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);

    let raw = store.stored().expect("record");
    assert!(
        raw.starts_with(r#"{"version":1,"deviceId":""#),
        "field order and compactness follow JSON.stringify"
    );
    let record = record_of(&store);
    let device_id = record["deviceId"].as_str().expect("deviceId");
    let uuid_v4 =
        Regex::new("^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$")
            .expect("regex");
    assert!(uuid_v4.is_match(device_id), "{device_id}");
    for field in ["signing", "sealing"] {
        let der = URL_SAFE_NO_PAD
            .decode(record[field].as_str().expect("key text"))
            .expect("base64url PKCS8");
        assert_eq!(der.len(), 48, "{field}: unpadded PKCS#8 v1 DER");
        assert_eq!(der[0], 0x30);
    }
    assert_ne!(record["signing"], record["sealing"]);

    let principal = keyring.principal();
    assert_eq!(
        (principal.kind, principal.id.as_str()),
        ("device", device_id)
    );
    let reopened = load_device_keyring(&store)
        .expect("load")
        .expect("a keyring");
    assert_eq!(reopened.public_keys(), keyring.public_keys());
    assert_eq!(reopened.principal(), principal);
}

#[test]
fn initialize_twice_reuses_the_record_instead_of_rotating_keys() {
    let store = MemoryStore::default();
    let first = initialize_device_keyring(&store).expect("first");
    let stored = store.stored();
    let second = initialize_device_keyring(&store).expect("second");
    assert_eq!(store.writes.load(Ordering::SeqCst), 1);
    assert_eq!(store.stored(), stored);
    assert_eq!(second.public_keys(), first.public_keys());
    assert_eq!(second.principal(), first.principal());
}

#[test]
fn two_machines_get_distinct_identities() {
    let one = initialize_device_keyring(&MemoryStore::default()).expect("one");
    let two = initialize_device_keyring(&MemoryStore::default()).expect("two");
    assert_ne!(one.principal().id, two.principal().id);
    assert_ne!(one.public_keys().signing, two.public_keys().signing);
    assert_ne!(one.public_keys().sealing, two.public_keys().sealing);
}

#[test]
fn load_without_a_record_is_none_and_writes_nothing() {
    let store = MemoryStore::default();
    assert!(load_device_keyring(&store).expect("load").is_none());
    assert_eq!(store.writes.load(Ordering::SeqCst), 0);
}

#[test]
fn a_record_of_the_wrong_shape_is_unreadable_and_never_echoed() {
    let secret = "SYNTHETIC-PRIVATE-9c1e";
    let shapes = [
        "not json".to_owned(),
        "[]".to_owned(),
        "null".to_owned(),
        r#"{"deviceId":"","signing":"AAAA","sealing":"AAAA"}"#.to_owned(),
        format!(r#"{{"deviceId":5,"signing":"{secret}","sealing":"AAAA"}}"#),
        format!(r#"{{"deviceId":"d","sealing":"{secret}"}}"#),
        format!(r#"{{"deviceId":"d","signing":7,"sealing":"{secret}"}}"#),
        format!(r#"{{"deviceId":"d","signing":"","sealing":"{secret}"}}"#),
        format!(r#"{{"deviceId":"d","signing":"!!","sealing":"{secret}"}}"#),
        format!(r#"{{"deviceId":"d","signing":"{secret}","sealing":"A"}}"#),
        format!(r#"{{"deviceId":"d","signing":"{secret}"}}"#),
    ];
    for shape in shapes {
        let store = MemoryStore::holding(&shape);
        let error = load_device_keyring(&store).err().expect("must refuse");
        assert!(matches!(error, DeviceKeysError::Unreadable), "{shape}");
        assert!(!error.to_string().contains(secret));
        let init = initialize_device_keyring(&store)
            .err()
            .expect("must refuse");
        assert!(matches!(init, DeviceKeysError::Unreadable), "{shape}");
        assert_eq!(store.stored().as_deref(), Some(shape.as_str()));
    }
}

#[test]
fn key_material_that_is_not_pkcs8_is_refused_without_echoing_it() {
    let secret = "SYNTHETICPRIVATEAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let store = MemoryStore::holding(&format!(
        r#"{{"deviceId":"d","signing":"{secret}","sealing":"{secret}"}}"#
    ));
    let error = load_device_keyring(&store).err().expect("must refuse");
    assert!(matches!(error, DeviceKeysError::Keyring(_)));
    assert!(!error.to_string().contains(secret));
}

#[test]
fn keystore_failures_pass_through_and_a_failed_read_never_generates_keys() {
    let store = MemoryStore::default();
    store.fail_read.store(true, Ordering::SeqCst);
    let read = initialize_device_keyring(&store).err().expect("read fails");
    assert!(matches!(read, DeviceKeysError::Store(_)));
    assert_eq!(read.to_string(), "synthetic read refusal");
    assert!(store.stored().is_none());

    store.fail_read.store(false, Ordering::SeqCst);
    store.fail_write.store(true, Ordering::SeqCst);
    let write = initialize_device_keyring(&store)
        .err()
        .expect("write fails");
    assert_eq!(write.to_string(), "synthetic write refusal");
    assert!(store.stored().is_none());
}

#[test]
fn the_record_survives_a_round_trip_through_the_secret_service_backend() {
    let saved: Arc<Mutex<Option<String>>> = Arc::default();
    let argv_seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let runner = {
        let saved = saved.clone();
        let argv_seen = argv_seen.clone();
        move |argv: &[String], input: Option<&str>| -> io::Result<SecretCommandResult> {
            argv_seen.lock().expect("argv").push(argv.to_vec());
            let mut saved = saved.lock().expect("saved");
            Ok(match argv[1].as_str() {
                "store" => {
                    *saved = input.map(str::to_owned);
                    SecretCommandResult {
                        code: 0,
                        stdout: String::new(),
                        stderr: String::new(),
                    }
                }
                _ => match saved.clone() {
                    Some(value) => SecretCommandResult {
                        code: 0,
                        stdout: format!("{value}\n"),
                        stderr: String::new(),
                    },
                    None => SecretCommandResult {
                        code: 1,
                        stdout: String::new(),
                        stderr: String::new(),
                    },
                },
            })
        }
    };
    let runner: Arc<dyn account_core::keyring::keystore::SecretCommandRunner> = Arc::new(runner);
    let open = || {
        create_os_key_store(
            "device-keys-v1",
            OsKeyStoreOptions {
                platform: "linux".to_owned(),
                run: runner.clone(),
                secrets: None,
                local_app_data: None,
                home_dir: "/home/u".to_owned(),
            },
        )
        .expect("linux store")
    };

    assert!(
        load_device_keyring(open().as_ref())
            .expect("load")
            .is_none()
    );
    let created = initialize_device_keyring(open().as_ref()).expect("initialize");
    let reopened = load_device_keyring(open().as_ref())
        .expect("load")
        .expect("a keyring");
    assert_eq!(reopened.public_keys(), created.public_keys());

    let record = saved.lock().expect("saved").clone().expect("stored record");
    let parsed: Value = serde_json::from_str(&record).expect("record");
    let signing = parsed["signing"].as_str().expect("signing");
    for argv in argv_seen.lock().expect("argv").iter() {
        assert!(argv.iter().all(|part| !part.contains(signing)));
    }
}
