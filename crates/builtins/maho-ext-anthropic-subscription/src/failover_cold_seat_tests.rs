//! Port of senpi `test/suite/regressions/10304-anthropic-subscription-cold-seed-bound.test.ts`.
//!
//! oh-my-openagent#10304: an attempt on any seat other than the one holding the session's prompt cache (the warm seat)
//! re-sends the whole conversation uncached, so one failing turn seeds at most one cold seat. The fake provider records
//! every dispatch per seat; the clock is fixed and the transient back-off is a no-op, so nothing here waits.
use super::*;
use maho_ai::auth::credential_store::InMemoryCredentialStore;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

const NOW: f64 = 1_800_000_000_000.0;
const HOUR_MS: f64 = 60.0 * 60.0 * 1_000.0;
const PROVIDER: &str = "provider";
/// The session's own turn retries on top of the first try (the default turn profile retries 5 times).
const SESSION_TURN_RETRIES: usize = 5;

#[derive(Clone, Copy)]
enum Reply {
    Ok,
    RateLimit,
    LongLimit,
    ServerError,
    UsageLimit,
}

fn reply_error(reply: Reply) -> Value {
    json!(match reply {
        Reply::Ok => unreachable!("a served reply is not an error"),
        Reply::RateLimit => format!("rate_limit retry-after-ms: {HOUR_MS}"),
        Reply::LongLimit => format!("rate_limit retry-after-ms: {}", 3.0 * HOUR_MS),
        Reply::ServerError => "server_error".to_owned(),
        Reply::UsageLimit => "You've hit your session limit \u{00b7} resets in 4 hours".to_owned(),
    })
}

/// Seat names carry a per-test prefix: session blocks are process-wide and tests run in parallel.
fn seats(prefix: &str) -> Vec<AccountSlot> {
    ["warm", "seat-b", "seat-c", "seat-d"]
        .into_iter()
        .map(|name| AccountSlot {
            name: format!("{prefix}{name}"),
            refresh: format!("r-{name}"),
            access: format!("a-{name}"),
            expires: NOW + 10.0 * HOUR_MS,
            source: AccountSource::Login,
            ..Default::default()
        })
        .collect()
}

async fn store_with(accounts: &[AccountSlot]) -> InMemoryCredentialStore {
    let store = InMemoryCredentialStore::new();
    let credential =
        crate::accounts::empty_credential().with_extra("accounts", serde_json::json!(accounts));
    store
        .modify(
            PROVIDER,
            Box::new(move |_| Box::pin(async move { Ok(Some(Credential::OAuth(credential))) })),
            None,
        )
        .await
        .expect("seed");
    store
}

async fn stored_seats(store: &InMemoryCredentialStore) -> Vec<AccountSlot> {
    let extra = store
        .read(PROVIDER, None)
        .await
        .expect("read")
        .expect("credential")
        .into_oauth()
        .expect("oauth")
        .extra;
    serde_json::from_value(extra.get("accounts").cloned().unwrap_or_default()).expect("accounts")
}

struct Dispatch {
    session: String,
    seat: String,
    try_id: usize,
}

struct FakeSeats<'a> {
    reply: &'a (dyn Fn(&str) -> Reply + Sync),
    dispatches: Mutex<Vec<Dispatch>>,
    tries: AtomicUsize,
}

impl<'a> FakeSeats<'a> {
    fn new(reply: &'a (dyn Fn(&str) -> Reply + Sync)) -> Self {
        Self {
            reply,
            dispatches: Mutex::default(),
            tries: AtomicUsize::new(0),
        }
    }
    fn dispatched(&self, session: &str) -> Vec<String> {
        self.dispatches
            .lock()
            .expect("dispatches")
            .iter()
            .filter(|dispatch| dispatch.session == session)
            .map(|dispatch| dispatch.seat.clone())
            .collect()
    }
    fn cold_seeds(&self, session: &str, warm: &str) -> Vec<String> {
        self.dispatched(session)
            .into_iter()
            .filter(|seat| seat != warm)
            .collect()
    }
    fn tries_that_dispatched(&self, session: &str) -> usize {
        self.dispatches
            .lock()
            .expect("dispatches")
            .iter()
            .filter(|dispatch| dispatch.session == session)
            .map(|dispatch| dispatch.try_id)
            .collect::<HashSet<_>>()
            .len()
    }
}

struct Messages(std::collections::VecDeque<Result<Value, Value>>);
impl AttemptMessages for Messages {
    fn next(&mut self) -> AttemptFuture<'_> {
        Box::pin(async { self.0.pop_front().transpose() })
    }
}

struct Turn<'a> {
    fake: &'a FakeSeats<'a>,
    session: &'a str,
    warm: Option<&'a str>,
    pinned: Option<&'a str>,
    at: f64,
    try_id: usize,
    served: Option<String>,
}

impl FailoverBoundary for Turn<'_> {
    fn select(&mut self, accounts: &[AccountSlot]) -> anyhow::Result<AccountSlot> {
        Ok(crate::affinity::select_account(
            accounts,
            &crate::affinity::AffinityOptions {
                session_id: Some(self.session),
                preferred_account: self.warm,
                pinned_account: self.pinned,
                ..Default::default()
            },
            self.at,
        )?)
    }
    fn run_attempt(&mut self, account: AccountSlot) -> AttemptFactoryFuture<'_> {
        self.fake
            .dispatches
            .lock()
            .expect("dispatches")
            .push(Dispatch {
                session: self.session.to_owned(),
                seat: account.name.clone(),
                try_id: self.try_id,
            });
        let messages = match (self.fake.reply)(&account.name) {
            Reply::Ok => vec![Ok(json!({"type": "done", "seat": account.name}))],
            reply => vec![Err(reply_error(reply))],
        };
        Box::pin(async move { Ok(Box::new(Messages(messages.into())) as Box<dyn AttemptMessages>) })
    }
    fn emit(&mut self, event: Value) {
        self.served = event["seat"].as_str().map(str::to_owned);
    }
    fn on_failover(
        &mut self,
        _event: FailoverEvent,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = anyhow::Result<()>> + Send + '_>> {
        Box::pin(async { Ok(()) })
    }
}

fn no_sleep(_delay_ms: u64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
    Box::pin(async {})
}

struct TurnInput<'a> {
    store: &'a InMemoryCredentialStore,
    fake: &'a FakeSeats<'a>,
    session: &'a str,
    warm: Option<&'a str>,
    turn_key: &'a str,
    pinned: Option<&'a str>,
    at: f64,
}

async fn try_turn(input: &TurnInput<'_>) -> anyhow::Result<String> {
    let accounts = stored_seats(input.store).await;
    let mut turn = Turn {
        fake: input.fake,
        session: input.session,
        warm: input.warm,
        pinned: input.pinned,
        at: input.at,
        try_id: input.fake.tries.fetch_add(1, Ordering::SeqCst),
        served: None,
    };
    let at = input.at;
    let sleep: &RetrySleep = &no_sleep;
    run_failover(
        FailoverOptions {
            accounts: &accounts,
            store: input.store,
            provider: PROVIDER,
            now: &move || at,
            base_block_ms: DEFAULT_RATE_LIMIT_BLOCK_MS,
            account_fallback: None,
            model: None,
            session_key: Some(input.session),
            signal: None,
            sleep: Some(sleep),
            persist_blocks: true,
            agent_dir: None,
            rechecked_accounts: None,
            warm_account: input.warm,
            turn_key: Some(input.turn_key),
        },
        &mut turn,
    )
    .await?;
    Ok(turn.served.unwrap_or_default())
}

async fn failing_turn(input: &TurnInput<'_>) -> Vec<anyhow::Result<String>> {
    let mut results = Vec::new();
    for _ in 0..=SESSION_TURN_RETRIES {
        let result = try_turn(input).await;
        let served = result.is_ok();
        results.push(result);
        if served {
            break;
        }
    }
    results
}

fn cold_limit(result: &anyhow::Result<String>) -> Option<&ColdSeedLimitError> {
    result
        .as_ref()
        .err()
        .and_then(|error| error.downcast_ref::<ColdSeedLimitError>())
}

#[tokio::test]
async fn a_cold_seat_that_keeps_failing_transiently_is_the_turns_only_cold_seat() {
    let seats = seats("transient-");
    let store = store_with(&seats).await;
    // The warm seat hits a rate limit; every other seat answers a server error.
    let reply = |seat: &str| {
        if seat == "transient-warm" {
            Reply::RateLimit
        } else {
            Reply::ServerError
        }
    };
    let fake = FakeSeats::new(&reply);
    let input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-transient",
        warm: Some("transient-warm"),
        turn_key: "turn-1",
        pinned: None,
        at: NOW,
    };

    let results = failing_turn(&input).await;

    let cold: HashSet<_> = fake
        .cold_seeds("s-transient", "transient-warm")
        .into_iter()
        .collect();
    assert_eq!(cold.len(), 1);
    assert_eq!(
        fake.tries_that_dispatched("s-transient"),
        SESSION_TURN_RETRIES + 1
    );
    for result in &results {
        assert!(
            result
                .as_ref()
                .expect_err("failing turn")
                .is::<ClassifiedSdkError>()
        );
    }
}

#[tokio::test]
async fn a_cold_seat_that_is_rate_limited_too_ends_the_turn() {
    let seats = seats("limited-");
    let store = store_with(&seats).await;
    let reply = |_: &str| Reply::RateLimit;
    let fake = FakeSeats::new(&reply);
    let input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-limited",
        warm: Some("limited-warm"),
        turn_key: "turn-1",
        pinned: None,
        at: NOW,
    };

    let results = failing_turn(&input).await;

    let cold = fake.cold_seeds("s-limited", "limited-warm");
    assert_eq!(cold.len(), 1);
    assert_eq!(
        cold_limit(&results[0]),
        Some(&ColdSeedLimitError {
            warm_account: "limited-warm".into(),
            cold_account: cold[0].clone(),
            soonest_unblock_at: None,
        })
    );
}

#[tokio::test]
async fn goal_recovery_waits_only_when_seat_c_is_blocked() {
    for blocked_c in [false, true] {
        let prefix = format!("goal-{blocked_c}-");
        let warm = format!("{prefix}warm");
        let seat_b = format!("{prefix}seat-b");
        let seat_c = format!("{prefix}seat-c");
        let accounts: Vec<_> = seats(&prefix)
            .into_iter()
            .take(3)
            .map(|mut seat| {
                if seat.name == warm || (blocked_c && seat.name == seat_c) {
                    seat.blocked_until = Some(NOW + 4.0 * HOUR_MS);
                    seat.block_reason = Some("rate_limit".into());
                }
                seat
            })
            .collect();
        let store = store_with(&accounts).await;
        let reply = |seat: &str| {
            if seat.ends_with("seat-b") {
                Reply::LongLimit
            } else {
                Reply::Ok
            }
        };
        let fake = FakeSeats::new(&reply);
        let session = format!("s-goal-{blocked_c}");
        let mut input = TurnInput {
            store: &store,
            fake: &fake,
            session: &session,
            warm: Some(warm.as_str()),
            turn_key: "turn-1",
            pinned: Some(seat_b.as_str()),
            at: NOW,
        };

        let result = try_turn(&input).await;

        assert_eq!(fake.dispatched(&session), [seat_b.clone()]);
        // The goal extension's retry time is the error's due-back time: none while an untried seat can serve now.
        assert_eq!(
            cold_limit(&result)
                .expect("the cold-seat refusal")
                .soonest_unblock_at,
            blocked_c.then_some(NOW + 3.0 * HOUR_MS)
        );
        if !blocked_c {
            input.turn_key = "turn-2";
            assert_eq!(try_turn(&input).await.expect("seat C serves"), seat_c);
        }
    }
}

#[tokio::test]
async fn sessions_sharing_a_spent_seat_each_seed_one_cold_seat() {
    let seats = seats("shared-");
    let store = store_with(&seats).await;
    // The shared seat is spent for every session (a shared verdict); the other seats are rate limited.
    let reply = |seat: &str| {
        if seat == "shared-warm" {
            Reply::UsageLimit
        } else {
            Reply::RateLimit
        }
    };
    let fake = FakeSeats::new(&reply);
    let sessions = ["s-1", "s-2", "s-3"];
    let keys: Vec<_> = sessions
        .iter()
        .map(|session| format!("{session}-turn"))
        .collect();
    let inputs: Vec<_> = sessions
        .iter()
        .zip(&keys)
        .map(|(session, turn_key)| TurnInput {
            store: &store,
            fake: &fake,
            session,
            warm: Some("shared-warm"),
            turn_key,
            pinned: None,
            at: NOW,
        })
        .collect();

    tokio::join!(
        failing_turn(&inputs[0]),
        failing_turn(&inputs[1]),
        failing_turn(&inputs[2])
    );

    for session in sessions {
        assert_eq!(fake.cold_seeds(session, "shared-warm").len(), 1);
    }
}

#[tokio::test]
async fn a_cold_seat_that_serves_the_turn_is_the_one_cold_seed() {
    let seats = seats("moves-");
    let store = store_with(&seats).await;
    let reply = |seat: &str| {
        if seat == "moves-warm" {
            Reply::RateLimit
        } else {
            Reply::Ok
        }
    };
    let fake = FakeSeats::new(&reply);
    let input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-moves",
        warm: Some("moves-warm"),
        turn_key: "turn-1",
        pinned: None,
        at: NOW,
    };

    let results = failing_turn(&input).await;

    assert_eq!(results.len(), 1);
    assert!(results[0].is_ok());
    assert_eq!(fake.cold_seeds("s-moves", "moves-warm").len(), 1);
}

#[tokio::test]
async fn a_later_turn_may_try_one_cold_seat_again_and_a_recovered_warm_seat_serves() {
    let seats = seats("next-");
    let store = store_with(&seats).await;
    let warm_down = AtomicBool::new(true);
    let reply = |seat: &str| {
        if seat == "next-warm" && !warm_down.load(Ordering::SeqCst) {
            Reply::Ok
        } else {
            Reply::RateLimit
        }
    };
    let fake = FakeSeats::new(&reply);
    let mut input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-next",
        warm: Some("next-warm"),
        turn_key: "turn-1",
        pinned: None,
        at: NOW,
    };

    failing_turn(&input).await;
    input.turn_key = "turn-2";
    let _ = try_turn(&input).await;
    let cold = fake.cold_seeds("s-next", "next-warm");
    assert_eq!(cold.len(), 2);
    assert_eq!(cold.iter().collect::<HashSet<_>>().len(), 2);

    forget_session_blocks_for("next-warm");
    warm_down.store(false, Ordering::SeqCst);
    assert_eq!(
        try_turn(&input).await.expect("warm seat serves"),
        "next-warm"
    );
}

#[tokio::test]
async fn a_pinned_account_that_fails_falls_through_to_the_healthy_warm_seat() {
    let seats = seats("pin-");
    let store = store_with(&seats).await;
    let reply = |seat: &str| {
        if seat == "pin-seat-b" {
            Reply::RateLimit
        } else {
            Reply::Ok
        }
    };
    let fake = FakeSeats::new(&reply);
    let input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-pin",
        warm: Some("pin-warm"),
        turn_key: "turn-1",
        pinned: Some("pin-seat-b"),
        at: NOW,
    };

    let result = try_turn(&input).await;

    assert_eq!(fake.dispatched("s-pin"), ["pin-seat-b", "pin-warm"]);
    assert_eq!(result.expect("warm seat serves"), "pin-warm");
}

#[tokio::test]
async fn a_turn_retry_may_re_run_on_the_cold_seat_it_already_sent_this_prefix_to() {
    let seats = seats("rerun-");
    let store = store_with(&seats).await;
    let cold_calls = AtomicUsize::new(0);
    let reply = |seat: &str| {
        if seat == "rerun-warm" {
            return Reply::RateLimit;
        }
        if cold_calls.fetch_add(1, Ordering::SeqCst) < 3 {
            Reply::ServerError
        } else {
            Reply::Ok
        }
    };
    let fake = FakeSeats::new(&reply);
    let input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-rerun",
        warm: Some("rerun-warm"),
        turn_key: "turn-1",
        pinned: None,
        at: NOW,
    };

    let results = failing_turn(&input).await;

    assert!(results.last().expect("a try").is_ok());
    let cold: HashSet<_> = fake
        .cold_seeds("s-rerun", "rerun-warm")
        .into_iter()
        .collect();
    assert_eq!(cold.len(), 1);
}

#[tokio::test]
async fn the_turns_cold_seat_record_expires() {
    let seats = seats("ttl-");
    let store = store_with(&seats).await;
    let first_cold = Mutex::new(None::<String>);
    let reply = |seat: &str| {
        if seat == "ttl-warm" {
            return Reply::LongLimit;
        }
        let mut first = first_cold.lock().expect("first cold");
        let first = first.get_or_insert_with(|| seat.to_owned());
        if first.as_str() == seat {
            Reply::LongLimit
        } else {
            Reply::Ok
        }
    };
    let fake = FakeSeats::new(&reply);
    let mut input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-ttl",
        warm: Some("ttl-warm"),
        turn_key: "turn-1",
        pinned: None,
        at: NOW,
    };

    let first = try_turn(&input).await;
    assert!(cold_limit(&first).is_some());

    input.at = NOW + 2.0 * HOUR_MS;
    assert!(try_turn(&input).await.is_ok());
    let cold: HashSet<_> = fake.cold_seeds("s-ttl", "ttl-warm").into_iter().collect();
    assert_eq!(cold.len(), 2);
}

#[tokio::test]
async fn a_warm_account_that_left_the_pool_does_not_make_every_account_cold() {
    let seats = seats("gone-");
    let store = store_with(&seats).await;
    let reply = |_: &str| Reply::RateLimit;
    let fake = FakeSeats::new(&reply);
    let input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-gone",
        warm: Some("gone-removed-account"),
        turn_key: "turn-1",
        pinned: None,
        at: NOW,
    };

    let _ = try_turn(&input).await;

    let dispatched: HashSet<_> = fake.dispatched("s-gone").into_iter().collect();
    assert_eq!(dispatched.len(), seats.len());
}

#[tokio::test]
async fn a_session_with_no_warm_seat_keeps_walking_the_pool() {
    let seats = seats("fresh-");
    let store = store_with(&seats).await;
    let reply = |_: &str| Reply::RateLimit;
    let fake = FakeSeats::new(&reply);
    let input = TurnInput {
        store: &store,
        fake: &fake,
        session: "s-fresh",
        warm: None,
        turn_key: "turn-1",
        pinned: None,
        at: NOW,
    };

    assert!(try_turn(&input).await.is_err());
    let dispatched: HashSet<_> = fake.dispatched("s-fresh").into_iter().collect();
    assert_eq!(dispatched.len(), seats.len());
}
