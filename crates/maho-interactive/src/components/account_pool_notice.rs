//! Port of senpi packages/coding-agent/src/modes/interactive/components/account-pool-notice.ts (senpi#8286).
//!
//! The calm notice for a turn every account of a pool refused, built only from the diagnostic's typed
//! fields: which accounts are out, why, until when, and the next step.

use maho_ai::provider_diagnostic_account_pool::{
    AccountPoolBlockedAccount, AccountPoolDiagnostic, AccountPoolNextStep,
};

fn at(epoch_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(epoch_ms)
        .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

fn account_line(account: &AccountPoolBlockedAccount) -> String {
    let until = match account.blocked_until {
        None => "until someone acts".to_owned(),
        Some(until) => format!("available again at {}", at(until)),
    };
    format!(
        "  {}: {}, {}",
        account.name,
        account.reason.replace('_', " "),
        until
    )
}

fn next_step_line(step: &AccountPoolNextStep) -> String {
    match step {
        AccountPoolNextStep::Wait { resets_at } => {
            format!(
                "The soonest account is available again at {}.",
                at(*resets_at)
            )
        }
        AccountPoolNextStep::Relogin { accounts } => {
            format!("Sign in again with /login for {}.", accounts.join(", "))
        }
        AccountPoolNextStep::Unblock { account } => format!(
            "Unblock or reset the account {} to use this provider again.",
            account
        ),
    }
}

/// The calm notice text for a refused account pool, or `None` when the diagnostic carries no pool.
pub fn account_pool_notice_text(pool: Option<&AccountPoolDiagnostic>) -> Option<String> {
    let pool = pool?;
    let mut lines = vec!["Every account for this provider is paused right now.".to_owned()];
    lines.extend(pool.accounts.iter().map(account_line));
    lines.push(next_step_line(&pool.next_step));
    Some(lines.join("\n"))
}
