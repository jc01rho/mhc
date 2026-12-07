//! Native Rust port of upstream `packages/omo-senpi/src/components/github-cli-reminder` at omo
//! v5.1.101 (`f266518aa656bc0cd2ba5bf1bcfa2a673f36d94e`).
//!
//! One upstream file per module: `detect.ts` → [`detect`], `index.ts` → [`index`].
//! `index.test.ts` is carried into `tests/index.rs`.

pub mod detect;
pub mod index;

pub use detect::{line_runs_gh, tool_call_runs_gh};
pub use index::{
    GITHUB_CLI_REMINDER, GITHUB_CLI_REMINDER_CONFIG_KEY, GithubCliReminderComponent,
    GithubCliReminderComponentOptions, LoadEnabled, default_load_enabled,
};
