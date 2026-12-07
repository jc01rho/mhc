//! omo `session-owed-revoke.test.ts` (#12281) at the layer this crate owns: `owe_revoke` and
//! `settle_owed_revokes` are driven directly against an in-memory service that holds each
//! account's devices. The logout that records an owe and the store that holds the sign-in belong
//! to the session module. The clock is the `now_ms` a test passes.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use account_core::credential_owner::CredentialOwner;
use account_core::device_name::device_platform;
use account_core::machine_reconcile::{
    BoxError, Method, ServiceFuture, ServiceRequest, UnitFuture, staging_path,
};
use account_core::owed_revoke::{
    OwedRevokeOutcome, SettleOptions, account_of_credentials, owe_revoke, owed_revoke_path,
    settle_owed_revokes,
};
use account_core::protocol::{Credentials, RequestFailure, SignInError};
use futures::executor::block_on;
use serde_json::{Value, json};

use super::support::{
    ACCOUNT_ID, DAY_MS, NOW_MS, TemporaryHome, credentials, locked, refusal, temporary_home,
};

type RequestFn = dyn Fn(ServiceRequest) -> ServiceFuture + Send + Sync;

const ACCOUNT: &str = "account-12281";
const EPOCH: &str = "1970-01-01T00:00:00.000Z";

struct Row {
    id: String,
    kind: String,
    platform: String,
    revoked: bool,
}

struct State {
    accounts: HashMap<String, Vec<Row>>,
    bearers: HashMap<String, (String, String)>,
    refused: Option<(&'static str, u16)>,
    dies: bool,
    calls: Vec<String>,
}

/// A service holding each account's devices. A bearer names its device and account;
/// `GET /v1/devices` lists the caller's account (machine devices in `devices`, browser devices in
/// `browsers`), `DELETE /v1/devices/:id` revokes a device of that account (404 for any other),
/// and `refused` makes every revoke answer that refusal. Each request is recorded as
/// `METHOD path bearer`.
struct World {
    state: Mutex<State>,
    home: TemporaryHome,
    locks: AtomicUsize,
}

fn this_platform() -> &'static str {
    device_platform().expect("a supported platform").as_str()
}

fn list(bearer: &str) -> String {
    format!("GET /v1/devices Bearer {bearer}")
}

fn revoke(device: &str, bearer: &str) -> String {
    format!("DELETE /v1/devices/{device} Bearer {bearer}")
}

impl World {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State {
                accounts: HashMap::new(),
                bearers: HashMap::new(),
                refused: None,
                dies: false,
                calls: Vec::new(),
            }),
            home: temporary_home(),
            locks: AtomicUsize::new(0),
        })
    }

    /// A world in which `device-1` signed out of `ACCOUNT` while the service was unreachable.
    fn owed() -> Arc<Self> {
        let world = Self::new();
        world.sign_in("device-1", ACCOUNT);
        world.owe("device-1", Some(ACCOUNT));
        world
    }

    fn owed_path(&self) -> PathBuf {
        owed_revoke_path(
            self.home.path().to_str().expect("a UTF-8 temporary path"),
            "credential-1",
        )
    }

    fn add(&self, account: &str, id: &str, kind: &str, platform: &str) {
        locked(&self.state)
            .accounts
            .entry(account.to_owned())
            .or_default()
            .push(Row {
                id: id.to_owned(),
                kind: kind.to_owned(),
                platform: platform.to_owned(),
                revoked: false,
            });
    }

    /// A sign-in shaped like a real grant: its account rides only in the owner record.
    fn sign_in(&self, device: &str, account: &str) -> Credentials {
        self.add(account, device, "cli", this_platform());
        locked(&self.state).bearers.insert(
            format!("access-{device}"),
            (account.to_owned(), device.to_owned()),
        );
        let mut signed_in = credentials(&format!("CLI {device}"));
        signed_in.grant.token.access_token = format!("access-{device}");
        signed_in.grant.device.id = device.to_owned();
        signed_in.account_id = None;
        signed_in.grant.owner = Some(CredentialOwner {
            account_id: account.to_owned(),
            device_id: device.to_owned(),
            family_id: format!("family-{device}"),
            generation: 1,
            owner_handle: "h".to_owned(),
        });
        signed_in
    }

    fn handle(&self, request: &ServiceRequest) -> Result<Value, BoxError> {
        let mut state = locked(&self.state);
        let bearer = request
            .headers
            .iter()
            .find(|(key, _)| key == "authorization")
            .map_or("-", |(_, value)| value.as_str())
            .to_owned();
        state.calls.push(format!(
            "{} {} {}",
            request.method.as_str(),
            request.path,
            bearer
        ));
        let caller = state
            .bearers
            .get(bearer.trim_start_matches("Bearer "))
            .cloned();
        let account = caller
            .as_ref()
            .map(|(account, _)| account.clone())
            .unwrap_or_default();
        if request.method == Method::Get && request.path == "/v1/devices" {
            let current = caller.as_ref().map(|(_, device)| device.as_str());
            let rows = state
                .accounts
                .get(&account)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let listed = |browsers: bool| {
                rows.iter()
                    .filter(|row| (row.kind == "browser") == browsers)
                    .map(|row| {
                        json!({
                            "id": row.id,
                            "kind": row.kind,
                            "platform": row.platform,
                            "revokedAt": row.revoked.then_some(EPOCH),
                            "current": Some(row.id.as_str()) == current,
                        })
                    })
                    .collect::<Vec<_>>()
            };
            return Ok(json!({ "devices": listed(false), "browsers": listed(true) }));
        }
        if state.dies {
            return Err("the request was aborted".into());
        }
        if let Some((code, status)) = state.refused {
            return Err(refusal(code, status));
        }
        let id = request
            .path
            .strip_prefix("/v1/devices/")
            .unwrap_or_default();
        let row = state
            .accounts
            .get_mut(&account)
            .and_then(|rows| rows.iter_mut().find(|row| row.id == id));
        match row {
            Some(row) => {
                row.revoked = true;
                Ok(Value::Null)
            }
            None => Err(refusal("not_found", 404)),
        }
    }

    fn settle_via(
        self: &Arc<Self>,
        signed_in: &Credentials,
        now_ms: i64,
        request: &RequestFn,
    ) -> Result<OwedRevokeOutcome, BoxError> {
        let world = Arc::clone(self);
        let under_lock = move |action: UnitFuture| -> UnitFuture {
            world.locks.fetch_add(1, Ordering::SeqCst);
            action
        };
        let path = self.owed_path();
        block_on(settle_owed_revokes(SettleOptions {
            path: &path,
            signed_in,
            now_ms,
            request,
            locked: &under_lock,
        }))
    }

    fn settle(
        self: &Arc<Self>,
        signed_in: &Credentials,
        now_ms: i64,
    ) -> Result<OwedRevokeOutcome, BoxError> {
        let world = Arc::clone(self);
        let request = move |request: ServiceRequest| -> ServiceFuture {
            let world = Arc::clone(&world);
            Box::pin(async move { world.handle(&request) })
        };
        self.settle_via(signed_in, now_ms, &request)
    }

    fn owe(&self, device: &str, account: Option<&str>) {
        owe_revoke(&self.owed_path(), device, account, NOW_MS).expect("the owe is written");
    }

    fn write_owed_file(&self, text: &str) {
        let path = self.owed_path();
        fs::create_dir_all(path.parent().expect("a directory")).expect("the directory");
        fs::write(path, text).expect("the owed file");
    }

    fn owed_devices(&self) -> Vec<String> {
        let text = fs::read_to_string(self.owed_path()).expect("the owed file");
        let file: Value = serde_json::from_str(&text).expect("a JSON file");
        file["owed"]
            .as_array()
            .expect("an owed list")
            .iter()
            .map(|entry| entry["device"].as_str().expect("a device").to_owned())
            .collect()
    }

    /// A directory where the next write's staging file would go, so that write fails.
    fn block_writes(&self) {
        let path = self.owed_path();
        fs::create_dir_all(path.parent().expect("a directory")).expect("the directory");
        fs::create_dir(staging_path(&path)).expect("an obstacle");
    }

    fn refuse(&self, refused: Option<(&'static str, u16)>) {
        locked(&self.state).refused = refused;
    }

    fn calls(&self) -> Vec<String> {
        locked(&self.state).calls.clone()
    }

    fn clear_calls(&self) {
        locked(&self.state).calls.clear();
    }

    fn lock_count(&self) -> usize {
        self.locks.load(Ordering::SeqCst)
    }
}

mod an_unconfirmed_sign_out_owes_its_revoke_to_the_next_sign_in {
    use super::*;

    #[test]
    fn the_new_device_revokes_the_old_one_once() {
        let world = World::owed();
        let second = world.sign_in("device-2", ACCOUNT);

        let outcome = world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(outcome, OwedRevokeOutcome::default());
        assert_eq!(
            world.calls(),
            [
                list("access-device-2"),
                revoke("device-1", "access-device-2")
            ]
        );
        assert_eq!(world.lock_count(), 1);
        assert!(!world.owed_path().exists());

        world.clear_calls();
        world.settle(&second, NOW_MS).expect("settle again");
        assert!(world.calls().is_empty());
    }

    #[test]
    fn a_sign_in_with_nothing_owed_asks_nothing() {
        let world = World::new();
        let second = world.sign_in("device-2", ACCOUNT);

        let outcome = world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(outcome, OwedRevokeOutcome::default());
        assert!(world.calls().is_empty());
    }

    #[test]
    fn an_owe_the_service_cannot_take_is_kept_reported_unsent_and_sent_by_the_next_sign_in() {
        let world = World::owed();
        world.refuse(Some(("unavailable", 503)));
        let second = world.sign_in("device-2", ACCOUNT);

        let outcome = world.settle(&second, NOW_MS).expect("the sign-in settles");
        assert_eq!(
            outcome,
            OwedRevokeOutcome {
                unsent: 1,
                ..OwedRevokeOutcome::default()
            }
        );
        assert_eq!(world.lock_count(), 0);
        assert!(world.owed_path().exists());

        world.refuse(None);
        world.clear_calls();
        let third = world.sign_in("device-3", ACCOUNT);
        world.settle(&third, NOW_MS).expect("settle");
        assert_eq!(
            world.calls(),
            [
                list("access-device-3"),
                revoke("device-1", "access-device-3")
            ]
        );
    }

    #[test]
    fn a_rate_limited_revoke_is_kept_and_the_next_sign_in_sends_it() {
        let world = World::owed();
        world.refuse(Some(("rate_limited", 429)));
        let second = world.sign_in("device-2", ACCOUNT);

        let outcome = world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(outcome.unsent, 1);
        assert!(world.owed_path().exists());

        world.refuse(None);
        world.clear_calls();
        let third = world.sign_in("device-3", ACCOUNT);
        world.settle(&third, NOW_MS).expect("settle");
        assert_eq!(
            world.calls(),
            [
                list("access-device-3"),
                revoke("device-1", "access-device-3")
            ]
        );
    }

    #[test]
    fn a_lasting_refusal_is_reported_by_its_code_and_never_sent_again() {
        for (code, status) in [("forbidden", 403), ("unauthorized", 401)] {
            let world = World::owed();
            world.refuse(Some((code, status)));
            let second = world.sign_in("device-2", ACCOUNT);

            let outcome = world.settle(&second, NOW_MS).expect("settle");
            assert_eq!(outcome.refused, [code]);
            assert_eq!(outcome.unsent, 0);

            world.refuse(None);
            world.clear_calls();
            let third = world.sign_in("device-3", ACCOUNT);
            world.settle(&third, NOW_MS).expect("settle");
            assert!(world.calls().is_empty());
        }
    }

    #[test]
    fn a_device_the_service_no_longer_has_is_settled_without_a_report() {
        let world = World::owed();
        world.refuse(Some(("not_found", 404)));
        let second = world.sign_in("device-2", ACCOUNT);

        let outcome = world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(outcome, OwedRevokeOutcome::default());
        assert!(!world.owed_path().exists());
    }

    #[test]
    fn an_owe_on_one_account_waits_for_a_sign_in_to_its_own_account() {
        let world = World::owed();
        let other = world.sign_in("device-other", "account-other");

        world.settle(&other, NOW_MS).expect("settle");
        assert_eq!(world.calls(), [list("access-device-other")]);
        assert!(world.owed_path().exists());

        world.clear_calls();
        let third = world.sign_in("device-3", ACCOUNT);
        world.settle(&third, NOW_MS).expect("settle");
        assert_eq!(
            world.calls(),
            [
                list("access-device-3"),
                revoke("device-1", "access-device-3")
            ]
        );
    }

    #[test]
    fn an_owed_device_its_own_account_no_longer_lists_is_settled_without_a_revoke() {
        let world = World::new();
        world.owe("device-1", Some(ACCOUNT));
        let second = world.sign_in("device-2", ACCOUNT);

        world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(world.calls(), [list("access-device-2")]);
        assert!(!world.owed_path().exists());
    }

    #[test]
    fn an_owed_device_removed_on_the_devices_page_is_settled_without_a_request() {
        let world = World::owed();
        let second = world.sign_in("device-2", ACCOUNT);
        let mut state = locked(&world.state);
        for row in state.accounts.entry(ACCOUNT.to_owned()).or_default() {
            row.revoked = row.id == "device-1";
        }
        drop(state);

        world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(world.calls(), [list("access-device-2")]);
        assert!(!world.owed_path().exists());
    }

    #[test]
    fn an_owe_naming_a_desktop_a_browser_or_another_platform_is_dropped_unsent() {
        let elsewhere = if this_platform() == "windows" {
            "linux"
        } else {
            "windows"
        };
        for (id, kind, platform) in [
            ("desktop-1", "desktop", this_platform()),
            ("browser-1", "browser", "web"),
            ("elsewhere-1", "cli", elsewhere),
        ] {
            let world = World::new();
            world.add(ACCOUNT, id, kind, platform);
            world.write_owed_file(
                &json!({ "owed": [{ "device": id, "account": ACCOUNT, "at": EPOCH }] }).to_string(),
            );
            let second = world.sign_in("device-2", ACCOUNT);

            world.settle(&second, NOW_MS).expect("settle");
            assert_eq!(
                world.calls(),
                [list("access-device-2")],
                "{kind} on {platform}"
            );
            assert!(!world.owed_path().exists());
        }
    }

    #[test]
    fn an_owe_that_names_no_account_is_sent_only_by_a_sign_in_whose_account_lists_it() {
        let world = World::new();
        world.sign_in("device-1", ACCOUNT);
        world.owe("device-1", None);

        for device in ["device-x", "device-y"] {
            let other = world.sign_in(device, "account-other");
            world.settle(&other, NOW_MS).expect("settle");
        }
        assert_eq!(
            world.calls(),
            [list("access-device-x"), list("access-device-y")]
        );

        world.clear_calls();
        let second = world.sign_in("device-2", ACCOUNT);
        world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(
            world.calls(),
            [
                list("access-device-2"),
                revoke("device-1", "access-device-2")
            ]
        );
    }

    #[test]
    fn an_owe_with_no_account_that_nothing_lists_expires_after_thirty_days() {
        let world = World::new();
        world.owe("device-gone", None);
        let second = world.sign_in("device-2", ACCOUNT);

        let at_the_limit = world
            .settle(&second, NOW_MS + 30 * DAY_MS)
            .expect("settle at the limit");
        assert_eq!(at_the_limit.expired, 0);
        assert!(world.owed_path().exists());

        let past_it = world
            .settle(&second, NOW_MS + 30 * DAY_MS + 1)
            .expect("settle past the limit");
        assert_eq!(past_it.expired, 1);
        assert!(!world.owed_path().exists());
    }
}

mod an_owe_never_blocks_a_sign_in_and_is_never_lost_silently {
    use super::*;

    #[test]
    fn an_owe_file_that_cannot_be_rewritten_fails_the_settle_after_the_revoke_went_out() {
        let world = World::owed();
        world.owe("device-elsewhere", Some("account-other"));
        world.block_writes();
        let second = world.sign_in("device-2", ACCOUNT);

        let error = world
            .settle(&second, NOW_MS)
            .expect_err("the owe file cannot be rewritten");
        assert!(error.is::<std::io::Error>());
        assert_eq!(
            world.calls(),
            [
                list("access-device-2"),
                revoke("device-1", "access-device-2")
            ]
        );
    }

    #[test]
    fn a_request_that_dies_with_the_sign_in_fails_the_settle_and_keeps_the_owe() {
        let world = World::owed();
        locked(&world.state).dies = true;
        let second = world.sign_in("device-2", ACCOUNT);

        let error = world
            .settle(&second, NOW_MS)
            .expect_err("the revoke was aborted");
        assert!(!error.is::<SignInError>());
        assert!(world.owed_path().exists());
    }

    #[test]
    fn a_reply_that_is_not_a_device_list_fails_the_settle_and_keeps_the_owe() {
        let world = World::owed();
        let second = world.sign_in("device-2", ACCOUNT);
        let nonsense = |_request: ServiceRequest| -> ServiceFuture {
            Box::pin(async { Ok(json!({ "devices": "nope" })) })
        };

        let error = world
            .settle_via(&second, NOW_MS, &nonsense)
            .expect_err("an invalid reply");
        let invalid = error
            .downcast_ref::<SignInError>()
            .expect("a sign-in error");
        assert_eq!(invalid.message, "The service returned an invalid response.");
        assert!(world.owed_path().exists());
    }

    #[test]
    fn an_owe_file_that_cannot_be_written_fails_the_owe() {
        let world = World::new();
        world.block_writes();

        let result = owe_revoke(&world.owed_path(), "device-1", Some(ACCOUNT), NOW_MS);
        assert!(result.is_err());
        assert!(!world.owed_path().exists());
    }

    #[test]
    fn a_revoke_that_got_no_answer_is_kept_for_the_next_sign_in() {
        let world = World::owed();
        let second = world.sign_in("device-2", ACCOUNT);
        let backing = Arc::clone(&world);
        let unreachable = move |request: ServiceRequest| -> ServiceFuture {
            if request.method == Method::Get {
                let answer = backing.handle(&request);
                Box::pin(async move { answer })
            } else {
                Box::pin(async {
                    Err(Box::new(RequestFailure {
                        not_sent: true,
                        response_status: None,
                    }) as BoxError)
                })
            }
        };

        let outcome = world
            .settle_via(&second, NOW_MS, &unreachable)
            .expect("settle");
        assert_eq!(
            outcome,
            OwedRevokeOutcome {
                unsent: 1,
                ..OwedRevokeOutcome::default()
            }
        );
        assert!(world.owed_path().exists());
    }

    #[test]
    fn a_settle_keeps_the_owes_it_could_not_judge_and_forgets_the_rest() {
        let world = World::owed();
        world.owe("device-elsewhere", Some("account-other"));
        let second = world.sign_in("device-2", ACCOUNT);

        world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(world.owed_devices(), ["device-elsewhere"]);
        assert_eq!(world.lock_count(), 1);
    }

    #[test]
    fn a_clock_reading_outside_the_date_range_fails_the_owe_and_writes_nothing() {
        let world = World::new();

        let result = owe_revoke(&world.owed_path(), "device-1", Some(ACCOUNT), i64::MAX);
        assert!(result.is_err());
        assert!(!world.owed_path().exists());
    }

    #[test]
    fn a_rename_that_fails_leaves_no_staging_file_behind() {
        let world = World::new();
        let path = world.owed_path();
        fs::create_dir_all(path.join("occupied")).expect("a directory where the file goes");

        let result = owe_revoke(&path, "device-1", Some(ACCOUNT), NOW_MS);
        assert!(result.is_err());
        assert!(path.is_dir());
        assert!(!staging_path(&path).exists());
    }

    #[test]
    fn the_oldest_owe_past_the_cap_is_dropped_and_counted() {
        let world = World::new();
        let full: Vec<Value> = (0..20)
            .map(|index| json!({ "device": format!("old-{index}"), "account": ACCOUNT, "at": EPOCH }))
            .collect();
        world.write_owed_file(&json!({ "owed": full }).to_string());

        let dropped =
            owe_revoke(&world.owed_path(), "device-1", Some(ACCOUNT), NOW_MS).expect("the owe");
        assert_eq!(dropped, 1);
        let kept = world.owed_devices();
        assert_eq!(kept.len(), 20);
        assert!(!kept.contains(&"old-0".to_owned()));
        assert_eq!(kept.last().map(String::as_str), Some("device-1"));
    }

    #[test]
    fn owing_the_same_device_again_replaces_its_entry() {
        let world = World::new();
        world.owe("device-1", Some(ACCOUNT));
        world.owe("device-9", Some(ACCOUNT));

        let dropped =
            owe_revoke(&world.owed_path(), "device-1", Some("account-2"), NOW_MS).expect("the owe");
        assert_eq!(dropped, 0);
        assert_eq!(world.owed_devices(), ["device-9", "device-1"]);
    }

    #[test]
    fn an_unreadable_owe_file_owes_nothing_and_the_next_owe_replaces_it() {
        let world = World::new();
        world.write_owed_file("{not json");
        let second = world.sign_in("device-2", ACCOUNT);

        let outcome = world.settle(&second, NOW_MS).expect("settle");
        assert_eq!(outcome, OwedRevokeOutcome::default());
        assert!(world.calls().is_empty());

        world.owe("device-1", Some(ACCOUNT));
        assert_eq!(world.owed_devices(), ["device-1"]);
    }

    #[test]
    fn one_invalid_entry_makes_the_whole_file_owe_nothing() {
        let world = World::new();
        world.write_owed_file(
            &json!({ "owed": [
                { "device": "device-1", "account": ACCOUNT, "at": EPOCH },
                { "device": "", "at": EPOCH },
            ] })
            .to_string(),
        );
        let second = world.sign_in("device-2", ACCOUNT);

        world.settle(&second, NOW_MS).expect("settle");
        assert!(world.calls().is_empty());
    }

    #[test]
    fn the_owe_file_is_private() {
        let world = World::new();
        world.owe("device-1", Some(ACCOUNT));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = world.owed_path();
            let mode = |path: &std::path::Path| {
                fs::metadata(path).expect("metadata").permissions().mode() & 0o777
            };
            assert_eq!(mode(&path), 0o600);
            assert_eq!(mode(path.parent().expect("a directory")), 0o700);
        }
    }
}

mod reads_what_a_sign_in_carries {
    use super::*;

    #[test]
    fn the_settle_future_can_be_handed_to_another_thread() {
        fn assert_send<T: Send>(_: &T) {}
        let world = World::new();
        let signed_in = world.sign_in("device-2", ACCOUNT);
        let path = world.owed_path();
        let request =
            |_request: ServiceRequest| -> ServiceFuture { Box::pin(async { Ok(Value::Null) }) };
        let under_lock = |action: UnitFuture| -> UnitFuture { action };

        assert_send(&settle_owed_revokes(SettleOptions {
            path: &path,
            signed_in: &signed_in,
            now_ms: NOW_MS,
            request: &request,
            locked: &under_lock,
        }));
    }

    #[test]
    fn the_owner_record_names_the_account_before_the_stamped_one() {
        let mut signed_in = credentials("box");
        assert_eq!(
            account_of_credentials(&signed_in).as_deref(),
            Some(ACCOUNT_ID)
        );

        signed_in.grant.owner = Some(CredentialOwner {
            account_id: "owner-account".to_owned(),
            device_id: "device-1".to_owned(),
            family_id: "family-1".to_owned(),
            generation: 1,
            owner_handle: "h".to_owned(),
        });
        assert_eq!(
            account_of_credentials(&signed_in).as_deref(),
            Some("owner-account")
        );

        signed_in.grant.owner = None;
        signed_in.account_id = None;
        assert_eq!(account_of_credentials(&signed_in), None);
    }

    #[test]
    fn the_owed_file_sits_beside_the_signed_out_marker() {
        let path = owed_revoke_path("/home/user", "abc");
        assert!(path.starts_with("/home/user"));
        assert!(path.ends_with(std::path::Path::new(
            ".omo/account-state/abc.revoke-owed.json"
        )));
    }
}
