use std::cell::Cell;
use std::path::Path;
use std::sync::{Arc, Mutex};

use account_core::device_invite::{RedeemClaims, invite_redeem_transcript};
use account_core::device_invite_redeem::{
    InviteRedeem, OwnerOnlyPass, PendingKeysError, RedeemError, pending_invite_keys_file_in,
    redeem_device_invite,
};
use account_core::device_keys::{DeviceKeys, generate_device_keys};
use account_core::protocol::JsonRequest;
use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use device_service_core::local_api::LocalApiError;
use device_service_core::local_api::access::EntryKind;
use device_service_core::owner_only::{OwnerOnlyEntry, OwnerOnlyVerified, protect_owner_only};
use regex::Regex;
use serde_json::{Value, json};

const API: &str = "https://auth.example.test";
const ISSUER: &str = "https://auth.example.test";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Protected {
    entry: String,
    kind: &'static str,
    file_bytes: Option<u64>,
}

type Passes = Arc<Mutex<Vec<Vec<Protected>>>>;

fn relative(home: &Path, path: &Path) -> String {
    let entry = path
        .strip_prefix(home)
        .expect("inside the home")
        .to_string_lossy()
        .replace('\\', "/");
    let staged = Regex::new(r"\.json\..+\.tmp$").expect("regex");
    let id = Regex::new(r"[0-9a-f]{32}").expect("regex");
    let entry = staged.replace(&entry, ".json.<tmp>").into_owned();
    id.replace(&entry, "<id>").into_owned()
}

/// A pass that records what it saw, refuses a pass naming `refuse`, and otherwise applies the
/// real owner-only protection when `apply` is set.
fn recording(home: &Path, refuse: Option<EntryKind>, apply: bool) -> (Box<OwnerOnlyPass>, Passes) {
    let passes = Passes::default();
    let log = Arc::clone(&passes);
    let home = home.to_path_buf();
    let pass = move |entries: &[OwnerOnlyEntry<'_>]| {
        log.lock().expect("passes").push(
            entries
                .iter()
                .map(|entry| Protected {
                    entry: relative(&home, entry.path),
                    kind: entry.kind.label(),
                    file_bytes: (entry.kind == EntryKind::File)
                        .then(|| std::fs::metadata(entry.path).map_or(u64::MAX, |m| m.len())),
                })
                .collect(),
        );
        if let Some(kind) = refuse.filter(|kind| entries.iter().any(|entry| entry.kind == *kind)) {
            return Err(LocalApiError::new(
                "insecure_state_dir",
                format!("refused {}", kind.label()),
            ));
        }
        if apply {
            protect_owner_only(entries)
        } else {
            Ok(OwnerOnlyVerified::Posix { uid: 0 })
        }
    };
    (Box::new(pass), passes)
}

fn unprotected(_entries: &[OwnerOnlyEntry<'_>]) -> Result<OwnerOnlyVerified, LocalApiError> {
    Ok(OwnerOnlyVerified::Posix { uid: 0 })
}

fn entries_of(passes: &Passes) -> Vec<Vec<(String, &'static str)>> {
    passes
        .lock()
        .expect("passes")
        .iter()
        .map(|pass| {
            pass.iter()
                .map(|seen| (seen.entry.clone(), seen.kind))
                .collect()
        })
        .collect()
}

fn invite_dir(home: &Path) -> std::path::PathBuf {
    home.join(".omo").join("device-invite")
}

fn listing(home: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(invite_dir(home))
        .expect("the invite dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

fn keys() -> DeviceKeys {
    generate_device_keys().expect("device keys")
}

/// A file as an older build left it: written with no protection step; on POSIX its inherited
/// state is modelled as group/world-readable modes.
fn older_build_file(home: &Path, keys: &DeviceKeys) -> String {
    pending_invite_keys_file_in(API, home, Box::new(unprotected))
        .write(keys)
        .expect("older build write");
    let [name] = listing(home).try_into().expect("one file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = invite_dir(home);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("chmod dir");
        std::fs::set_permissions(dir.join(&name), std::fs::Permissions::from_mode(0o644))
            .expect("chmod file");
    }
    name
}

#[test]
fn a_write_protects_the_dir_and_the_empty_staged_file_before_the_keys_land_and_they_read_back() {
    let home = tempfile::tempdir().expect("home");
    let (pass, passes) = recording(home.path(), None, cfg!(unix));
    let file = pending_invite_keys_file_in(API, home.path(), pass);
    let keys = keys();

    file.write(&keys).expect("write");
    let staged = passes.lock().expect("passes")[0][1].clone();
    assert_eq!(
        staged.file_bytes,
        Some(0),
        "no key byte before the protection"
    );
    assert!(file.read().expect("read") == Some(keys));

    assert_eq!(
        entries_of(&passes),
        vec![
            vec![
                (".omo/device-invite".to_string(), "dir"),
                (".omo/device-invite/<id>.json.<tmp>".to_string(), "file"),
            ],
            vec![
                (".omo/device-invite".to_string(), "dir"),
                (".omo/device-invite/<id>.json".to_string(), "file"),
            ],
        ]
    );
    assert_eq!(listing(home.path()).len(), 1, "the staged file was renamed");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(invite_dir(home.path()).as_path()), 0o700);
        assert_eq!(mode(file.path()), 0o600);
    }
}

#[test]
fn a_protection_that_refuses_the_file_fails_the_write_and_no_file_holds_the_keys() {
    let home = tempfile::tempdir().expect("home");
    let (pass, _) = recording(home.path(), Some(EntryKind::File), false);
    let file = pending_invite_keys_file_in(API, home.path(), pass);

    let error = file.write(&keys()).expect_err("refused");

    assert!(
        matches!(&error, PendingKeysError::Protection(error) if error.reason == "refused file"),
        "{error:?}"
    );
    assert!(listing(home.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn keys_an_older_build_left_with_a_wider_protection_are_re_secured_in_place_and_still_read() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().expect("home");
    let keys = keys();
    let name = older_build_file(home.path(), &keys);
    let (pass, passes) = recording(home.path(), None, true);

    let read = pending_invite_keys_file_in(API, home.path(), pass)
        .read()
        .expect("read");

    assert!(read == Some(keys));
    assert_eq!(
        entries_of(&passes),
        vec![vec![
            (".omo/device-invite".to_string(), "dir"),
            (".omo/device-invite/<id>.json".to_string(), "file"),
        ]]
    );
    let mode = |path: &Path| {
        std::fs::metadata(path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(mode(invite_dir(home.path()).as_path()), 0o700);
    assert_eq!(mode(invite_dir(home.path()).join(name).as_path()), 0o600);
}

#[test]
fn keys_an_older_build_left_that_cannot_be_secured_are_removed_so_the_keys_step_runs_again() {
    let home = tempfile::tempdir().expect("home");
    older_build_file(home.path(), &keys());
    let (pass, _) = recording(home.path(), Some(EntryKind::File), false);

    let read = pending_invite_keys_file_in(API, home.path(), pass)
        .read()
        .expect("read");

    assert!(read.is_none());
    assert!(listing(home.path()).is_empty());
}

#[cfg(unix)]
#[test]
fn a_link_planted_at_the_pending_file_is_refused_and_removed_without_touching_its_target() {
    let home = tempfile::tempdir().expect("home");
    let elsewhere = tempfile::tempdir().expect("elsewhere");
    let file = pending_invite_keys_file_in(API, home.path(), Box::new(protect_owner_only));
    file.write(&keys()).expect("write");
    let target = elsewhere.path().join("keys.json");
    std::fs::rename(file.path(), &target).expect("move the keys away");
    std::os::unix::fs::symlink(&target, file.path()).expect("plant a link");

    assert!(file.read().expect("read").is_none());

    assert!(
        std::fs::symlink_metadata(file.path()).is_err(),
        "the link is removed"
    );
    assert!(
        std::fs::read_to_string(&target)
            .expect("the target is untouched")
            .contains("signingPrivateKey")
    );
}

#[test]
fn each_origin_has_its_own_pending_keys_and_a_removed_set_reads_as_none() {
    let home = tempfile::tempdir().expect("home");
    let first = pending_invite_keys_file_in(API, home.path(), Box::new(unprotected));
    let other = pending_invite_keys_file_in(
        "https://other.example.test",
        home.path(),
        Box::new(unprotected),
    );
    let keys = keys();

    first.write(&keys).expect("write");

    assert_ne!(first.path(), other.path());
    assert!(other.read().expect("read other").is_none());
    assert!(first.read().expect("read") == Some(keys));
    first.remove().expect("remove");
    first.remove().expect("removing nothing is not an error");
    assert!(first.read().expect("read after remove").is_none());
}

#[test]
fn a_file_that_is_not_a_key_set_reads_as_none_and_one_that_is_not_json_fails() {
    let home = tempfile::tempdir().expect("home");
    let file = pending_invite_keys_file_in(API, home.path(), Box::new(unprotected));
    std::fs::create_dir_all(invite_dir(home.path())).expect("dir");

    let empty_key = json!({
        "public": { "signingKey": "", "sealingKey": "s" },
        "private": { "signingPrivateKey": "p", "sealingPrivateKey": "q" },
    });
    std::fs::write(file.path(), empty_key.to_string()).expect("write");
    assert!(file.read().expect("read").is_none());

    std::fs::write(file.path(), "{").expect("write");
    match file.read() {
        Err(PendingKeysError::Json(_)) => {}
        Err(error) => panic!("expected a JSON error, got {error:?}"),
        Ok(read) => panic!("expected a JSON error, got a key set: {}", read.is_some()),
    }
}

fn grant_reply() -> Value {
    json!({
        "accessToken": "synthetic-access-token",
        "accessTokenExpiresAt": "2099-01-01T00:00:00.000Z",
        "refreshToken": "synthetic-refresh-token",
        "offlineGrant": "synthetic-offline-grant",
        "device": { "id": "device-1", "name": "Test CLI" },
        "replacedDeviceId": "device-0",
    })
}

fn assert_proof(body: &Value, keys: &DeviceKeys, machine_digest: Option<&str>) {
    let text = |key: &str| body[key].as_str().expect(key).to_string();
    let transcript = invite_redeem_transcript(
        ISSUER,
        &RedeemClaims {
            invite: text("invite"),
            iat: body["iat"].as_i64().expect("iat"),
            jti: text("jti"),
            machine_digest: machine_digest.map(str::to_owned),
            signing_key: text("signingKey"),
            sealing_key: text("sealingKey"),
        },
    )
    .expect("transcript");
    let public = URL_SAFE_NO_PAD
        .decode(&keys.public.signing_key)
        .expect("public key");
    let proof = URL_SAFE_NO_PAD.decode(text("proof")).expect("proof");
    UnparsedPublicKey::new(&ED25519, public)
        .verify(transcript.as_bytes(), &proof)
        .expect("the proof verifies under the invited key");
}

#[test]
fn a_redeem_proves_the_invited_key_with_the_machine_digest_and_answers_the_grant() {
    let keys = keys();
    let sent = Cell::new(None::<(String, JsonRequest)>);

    let grant = redeem_device_invite(
        |path, request| {
            sent.set(Some((path.to_string(), request)));
            Ok::<_, String>(grant_reply())
        },
        &InviteRedeem {
            invite: "dit1.acc.invite",
            issuer: ISSUER,
            keys: &keys,
            machine_digest: Some("machine-digest"),
            now: 1_700_000_000_999,
        },
    )
    .expect("redeem");

    assert_eq!(grant.device.id, "device-1");
    assert_eq!(
        grant.offline_grant.as_deref(),
        Some("synthetic-offline-grant")
    );
    let (path, request) = sent.take().expect("one request");
    assert_eq!(path, "/v1/device-invites/redeem");
    let body: Value = serde_json::from_str(&request.body).expect("JSON body");
    assert_eq!(body["invite"], "dit1.acc.invite");
    assert_eq!(body["iat"], 1_700_000_000);
    assert_eq!(body["signingKey"], keys.public.signing_key.as_str());
    assert_eq!(body["sealingKey"], keys.public.sealing_key.as_str());
    assert_eq!(body["machineDigest"], "machine-digest");
    assert!(body.get("authorization").is_none());
    assert_proof(&body, &keys, Some("machine-digest"));
}

#[test]
fn a_redeem_without_a_machine_digest_leaves_it_out_of_the_body_and_the_proof() {
    let keys = keys();
    let sent = Cell::new(None::<JsonRequest>);

    redeem_device_invite(
        |_, request| {
            sent.set(Some(request));
            Ok::<_, String>(grant_reply())
        },
        &InviteRedeem {
            invite: "dit1.acc.invite",
            issuer: ISSUER,
            keys: &keys,
            machine_digest: None,
            now: 1_700_000_000_000,
        },
    )
    .expect("redeem");

    let body: Value = serde_json::from_str(&sent.take().expect("one request").body).expect("JSON");
    assert!(body.get("machineDigest").is_none());
    assert_proof(&body, &keys, None);
}

#[test]
fn a_refused_request_and_an_invalid_reply_fail_the_redeem() {
    let keys = keys();
    let redeem = InviteRedeem {
        invite: "dit1.acc.invite",
        issuer: ISSUER,
        keys: &keys,
        machine_digest: None,
        now: 0,
    };

    let refused = redeem_device_invite(|_, _| Err("invite_expired".to_string()), &redeem)
        .expect_err("refused");
    assert!(matches!(&refused, RedeemError::Request(code) if code == "invite_expired"));

    let invalid = redeem_device_invite(
        |_, _| Ok::<_, String>(json!({ "accessToken": "only" })),
        &redeem,
    )
    .expect_err("invalid reply");
    assert!(matches!(&invalid, RedeemError::Reply(error) if !error.retryable));
}

#[test]
fn a_key_that_cannot_sign_fails_before_any_request() {
    let mut keys = keys();
    keys.private.signing_private_key = "not a key".to_string();
    let called = Cell::new(false);

    let error = redeem_device_invite(
        |_, _| {
            called.set(true);
            Ok::<_, String>(grant_reply())
        },
        &InviteRedeem {
            invite: "dit1.acc.invite",
            issuer: ISSUER,
            keys: &keys,
            machine_digest: None,
            now: 0,
        },
    )
    .expect_err("unusable key");

    assert!(matches!(error, RedeemError::Proof(_)));
    assert!(!called.get());
}
