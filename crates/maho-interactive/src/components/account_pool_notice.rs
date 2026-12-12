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

#[cfg(test)]
mod tests {
    use super::*;
    use maho_ai::provider_diagnostic_account_pool::{
        AccountPoolBlockedAccount, AccountPoolDiagnostic, AccountPoolNextStep,
    };

    const UNTIL: i64 = 1_795_359_840_000;

    #[test]
    fn renders_each_account_and_the_wait_step_as_a_calm_notice() {
        let pool = AccountPoolDiagnostic {
            accounts: vec![
                AccountPoolBlockedAccount {
                    name: "work".into(),
                    reason: "rate_limit".into(),
                    blocked_until: Some(UNTIL),
                },
                AccountPoolBlockedAccount {
                    name: "home".into(),
                    reason: "auth_error".into(),
                    blocked_until: None,
                },
            ],
            next_step: AccountPoolNextStep::Wait { resets_at: UNTIL },
        };
        let text = account_pool_notice_text(Some(&pool)).expect("notice");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[0],
            "Every account for this provider is paused right now."
        );
        assert_eq!(
            lines[1],
            "  work: rate limit, available again at 2026-12-08T13:00:00.000Z"
        );
        assert_eq!(lines[2], "  home: auth error, until someone acts");
        assert_eq!(
            lines[3],
            "The soonest account is available again at 2026-12-08T13:00:00.000Z."
        );
    }

    #[test]
    fn no_pool_detail_means_no_notice() {
        assert!(account_pool_notice_text(None).is_none());
    }

    #[test]
    fn relogin_and_unblock_steps_name_their_accounts() {
        let pool = AccountPoolDiagnostic {
            accounts: vec![AccountPoolBlockedAccount {
                name: "work".into(),
                reason: "billing".into(),
                blocked_until: None,
            }],
            next_step: AccountPoolNextStep::Unblock {
                account: "work".into(),
            },
        };
        let text = account_pool_notice_text(Some(&pool)).expect("notice");
        assert!(text.contains("Unblock or reset the account work"), "{text}");
        let pool = AccountPoolDiagnostic {
            next_step: AccountPoolNextStep::Relogin {
                accounts: vec!["work".into(), "home".into()],
            },
            ..pool
        };
        let text = account_pool_notice_text(Some(&pool)).expect("notice");
        assert!(
            text.contains("Sign in again with /login for work, home."),
            "{text}"
        );
    }
}
