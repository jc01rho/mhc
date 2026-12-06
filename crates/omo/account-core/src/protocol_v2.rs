//! omo `packages/account-core/src/protocol-v2.ts`: the owned (writer protocol 2) credential.
//! `ownedCredentialSchema` is `credentialSchema` without `freshAuthorizationProof` (stripped,
//! not refused), with a required `owner` and `writerFloor` fixed to 2. An invalid
//! `refreshAttempt` journal stays intact so the recovery boundary rejects it without a new
//! send.

use crate::protocol::Credentials;

pub fn validate_owned_credential(credentials: &Credentials) -> Result<(), String> {
    credentials.validate()?;
    if credentials.grant.owner.is_none() {
        return Err("owner is required for an owned credential".to_string());
    }
    if credentials.grant.writer_floor != Some(2) {
        return Err("writerFloor must be 2 for an owned credential".to_string());
    }
    Ok(())
}
