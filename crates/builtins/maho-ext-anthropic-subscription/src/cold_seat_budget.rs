//! Port of senpi `anthropic-subscription/cold-seat-budget.ts` (oh-my-openagent#10304).
//!
//! Prompt caches are per organization and every subscription seat is its own organization, so a turn sent to any seat
//! other than the one holding the session's cache (the warm seat) re-sends the whole conversation uncached. A turn may
//! pay that once: this remembers the one cold seat each session's current turn used, so the session's own retries of
//! that turn do not seed it, or another seat, again.
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex, PoisonError};

/// Sessions whose current turn a long-lived host remembers; the oldest-touched is dropped past it.
const MAX_TRACKED_SESSIONS: usize = 256;
/// A seat's copy of the prefix lasts no longer than the subscription lane's 1h prompt cache, so the record does not either.
pub const COLD_SEAT_RECORD_TTL_MS: f64 = 60.0 * 60.0 * 1_000.0;

struct ColdSeatRecord {
    session_key: String,
    turn_key: String,
    seat: String,
    recorded_at: f64,
}

/// Oldest-touched first.
static COLD_SEAT_BY_TURN: LazyLock<Mutex<VecDeque<ColdSeatRecord>>> =
    LazyLock::new(Default::default);

pub fn spent_cold_seat(
    session_key: Option<&str>,
    turn_key: Option<&str>,
    now: f64,
) -> Option<String> {
    let (session_key, turn_key) = (session_key?, turn_key?);
    let records = COLD_SEAT_BY_TURN
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    records
        .iter()
        .find(|record| record.session_key == session_key)
        .filter(|record| {
            record.turn_key == turn_key && now - record.recorded_at < COLD_SEAT_RECORD_TTL_MS
        })
        .map(|record| record.seat.clone())
}

pub fn record_cold_seat(session_key: Option<&str>, turn_key: Option<&str>, seat: &str, now: f64) {
    let (Some(session_key), Some(turn_key)) = (session_key, turn_key) else {
        return;
    };
    let mut records = COLD_SEAT_BY_TURN
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    records.retain(|record| record.session_key != session_key);
    records.push_back(ColdSeatRecord {
        session_key: session_key.to_owned(),
        turn_key: turn_key.to_owned(),
        seat: seat.to_owned(),
        recorded_at: now,
    });
    if records.len() > MAX_TRACKED_SESSIONS {
        records.pop_front();
    }
}

/// A served turn ends the turn's budget. Without a session key, clears every session (tests).
pub fn forget_cold_seat(session_key: Option<&str>) {
    let mut records = COLD_SEAT_BY_TURN
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match session_key {
        Some(session_key) => records.retain(|record| record.session_key != session_key),
        None => records.clear(),
    }
}

/// The turn stops instead of seeding another seat: the warm seat cannot serve it now and the one cold seat this turn
/// may use has failed. The next turn may try one cold seat again.
#[derive(Clone, Debug, PartialEq)]
pub struct ColdSeedLimitError {
    pub warm_account: String,
    pub cold_account: String,
    /// When the warm or tried cold seat is due back, only if no account can serve the next turn now.
    pub soonest_unblock_at: Option<f64>,
}

impl ColdSeedLimitError {
    pub const NAME: &'static str = "ColdSeedLimitError";
}

impl std::fmt::Display for ColdSeedLimitError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let until = self
            .soonest_unblock_at
            .and_then(|at| chrono::DateTime::from_timestamp_millis(at as i64))
            .map(|at| {
                format!(
                    " (due back by {})",
                    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
                )
            })
            .unwrap_or_default();
        write!(
            formatter,
            "Anthropic Subscription stopped this turn instead of moving it to a third account: the account that holds this session's prompt cache ({}) cannot serve it{until}, and the one other account a turn may try ({}) failed too. Each further account would re-send the whole conversation without a cache. The next turn may try one other account again.",
            self.warm_account, self.cold_account
        )
    }
}

impl std::error::Error for ColdSeedLimitError {}
