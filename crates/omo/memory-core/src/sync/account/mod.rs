//! Account-level trust, pairing and encrypted sync sessions.
//! Test sources: packages/memory-core/src/sync/account/{account-chain,batch-bound}.test.ts.
pub mod account_chain;
pub mod approve;
pub mod device_keyring;
pub mod device_switch;
pub mod enable;
pub mod freeze_eligibility;
pub mod freeze_settler;
pub mod http;
pub mod join;
pub mod pairing;
pub mod pairing_http;
pub mod recovery_http;
pub mod revocation_view;
pub mod sealer;
pub mod session;
pub mod verifier;
pub use approve::*;
pub use device_keyring::*;
pub use enable::*;
pub use join::*;
pub use session::*;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod pairing_flows_tests;

#[cfg(test)]
mod join_tests;

#[cfg(test)]
mod device_switch_tests;

#[cfg(test)]
mod account_chain_tests;

#[cfg(test)]
mod batch_bound_tests;

#[cfg(test)]
mod account_engine_tests;
