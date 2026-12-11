//! Turn ids promised to follow-ups (#15871, FAP).
//!
//! Upstream counterpart: `thread/gateway/turn-reservation.ts`. A follow-up queued for a session is promised the next
//! id above every id the session reported issuing and every id already promised to any of its deliveries, inside the
//! enqueue's own transaction, so two senders never promise one id. The drain tells the session's engine the floor
//! (`reserveTurnsThrough`), so no other run takes a promised id, and starts each follow-up at its own id.

use super::constants::QUEUED_TTL_MS;
use super::store_ops::{
    SqlExecutor, StoreContext, StoreError, row_i64, transaction, v_i64, v_opt_str, v_str,
};

/// The upsert that records a session's issued id: it writes only when the id rises, so a pass that learns nothing new
/// still writes nothing; `next_seq` is set only for a session not yet seen.
pub const NOTE_TURN_ISSUED_SQL: &str = "INSERT INTO session_meta (durable_id, next_seq, turn_epoch_issued) \
  VALUES (?, (SELECT COALESCE(MAX(seq), 0) + 1 FROM deliveries WHERE target_durable_id = ?), ?) \
  ON CONFLICT(durable_id) DO UPDATE SET turn_epoch_issued = excluded.turn_epoch_issued \
  WHERE COALESCE(turn_epoch_issued, 0) < excluded.turn_epoch_issued";

/// The next turn id a follow-up for `target_durable_id` is promised: one above the highest id the session reported
/// issuing and the highest one already promised to any of its deliveries.
pub fn reserve_turn(ctx: &StoreContext, target_durable_id: &str) -> Result<i64, StoreError> {
    let row = ctx.one(
        "SELECT \
           COALESCE((SELECT turn_epoch_issued FROM session_meta WHERE durable_id = ?), 0) AS issued, \
           COALESCE((SELECT MAX(reserved_turn_epoch) FROM deliveries WHERE target_durable_id = ?), 0) AS reserved",
        &[v_str(target_durable_id), v_str(target_durable_id)],
    )?;
    let issued = row.as_ref().map_or(0, |row| row_i64(row, "issued"));
    let reserved = row.as_ref().map_or(0, |row| row_i64(row, "reserved"));
    Ok(issued.max(reserved) + 1)
}

/// What a session's drain tells its engine: the highest id it reported issuing, and the highest one still promised
/// to an open follow-up.
pub fn turn_floor(ctx: &StoreContext, target_durable_id: &str) -> Result<(i64, i64), StoreError> {
    let row = ctx.one(
        &format!(
            "SELECT \
               COALESCE((SELECT turn_epoch_issued FROM session_meta WHERE durable_id = ?), 0) AS issued, \
               COALESCE((SELECT MAX(reserved_turn_epoch) FROM deliveries WHERE target_durable_id = ? AND state IN {}), 0) AS reserved",
            super::store_ops::OPEN_STATES
        ),
        &[v_str(target_durable_id), v_str(target_durable_id)],
    )?;
    let issued = row.as_ref().map_or(0, |row| row_i64(row, "issued"));
    let reserved = row.as_ref().map_or(0, |row| row_i64(row, "reserved"));
    Ok((issued, reserved))
}

/// The engine refused a follow-up's promised id because a run already took it (a run began before the store learned
/// of it): the session's issued id is recorded and the follow-up is promised the next free id, in one transaction.
pub fn rereserve_turn(
    ctx: &StoreContext,
    delivery_id: &str,
    target_durable_id: &str,
    issued: i64,
) -> Result<i64, StoreError> {
    transaction(ctx, "rereserve_turn", || {
        if issued > 0 {
            ctx.run(
                NOTE_TURN_ISSUED_SQL,
                &[
                    v_str(target_durable_id),
                    v_str(target_durable_id),
                    v_i64(issued),
                ],
            )?;
        }
        let next = reserve_turn(ctx, target_durable_id)?;
        ctx.run(
            "UPDATE deliveries SET reserved_turn_epoch = ? WHERE delivery_id = ?",
            &[v_i64(next), v_str(delivery_id)],
        )?;
        Ok(next)
    })
}

/// A live receiver holds a follow-up in order behind its running turn or the question it waits on: the row does not
/// expire while it is held, and a receiver parked on a question names that wait, as a delivery it took in would. It
/// writes only when the wait changes or half the queued lifetime has passed, so repeated passes do not rewrite the row.
pub fn hold_queued(
    ctx: &StoreContext,
    now: i64,
    delivery_id: &str,
    wait_kind: Option<&str>,
) -> Result<bool, StoreError> {
    transaction(ctx, "hold_queued", || {
        let expires_at = now.saturating_add(QUEUED_TTL_MS);
        let wait = wait_kind.map(str::to_owned);
        let written = ctx.run(
            "UPDATE deliveries SET expires_at = ?, wait_kind = ?, mode_effective = 'follow_up' \
             WHERE delivery_id = ? AND state = 'queued' \
             AND (wait_kind IS NOT ? OR expires_at <= ? OR mode_effective IS NOT 'follow_up')",
            &[
                v_i64(expires_at),
                v_opt_str(wait.clone()),
                v_str(delivery_id),
                v_opt_str(wait.clone()),
                v_i64(now.saturating_add(QUEUED_TTL_MS / 2)),
            ],
        )?;
        Ok(written > 0)
    })
}
