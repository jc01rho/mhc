use std::cell::{Cell, RefCell};
use std::future::ready;

use account_core::credential_owner::CredentialOwner;
use account_core::owned_refresh::{
    OwnedRefreshError, OwnedRefreshOptions, RotationError, refresh_owned_credential,
};
use account_core::protocol::{ApiRefusal, Credentials, DeviceRef, Grant, RefusalContext, Token};
use account_core::recovery_clock::RecoveryClockReading;
use account_core::refresh_attempt::{REFRESH_SEND_BUDGET_MS, RefreshAttempt};
use futures::executor::block_on;

pub(super) const ORIGIN: &str = "https://accounts.example.com";

pub(super) fn credential() -> Credentials {
    Credentials {
        grant: Grant {
            token: Token {
                access_token: "access-7".to_owned(),
                access_token_expires_at: "2000-01-01T00:00:00Z".to_owned(),
                refresh_token: "refresh-7".to_owned(),
            },
            device: DeviceRef {
                id: "device-a".to_owned(),
                name: "box".to_owned(),
            },
            offline_grant: None,
            owner: Some(CredentialOwner {
                account_id: "account-a".to_owned(),
                device_id: "device-a".to_owned(),
                family_id: "family-a".to_owned(),
                generation: 7,
                owner_handle: "handle-a".to_owned(),
            }),
            writer_floor: Some(2),
            fresh_authorization_proof: None,
        },
        signing_private_key: "synthetic-signing-key".to_owned(),
        sealing_private_key: "synthetic-sealing-key".to_owned(),
        refresh_state: None,
        credential_generation: None,
        account_id: None,
        refresh_attempt: None,
    }
}

#[derive(Clone, Copy)]
pub(super) enum Answer {
    Success,
    Transport,
    Refused(&'static str, u16),
    LateRefusal,
    WrongOwner,
    WrongGeneration,
    SameToken,
    WrongDevice,
    WrongFloor,
}

pub(super) struct World {
    pub(super) stored: RefCell<Credentials>,
    server: RefCell<Option<(String, Credentials, i64)>>,
    server_revoked: Cell<bool>,
    pub(super) writes: RefCell<Vec<Credentials>>,
    pub(super) sends: RefCell<Vec<RefreshAttempt>>,
    pub(super) reading: RefCell<Option<RecoveryClockReading>>,
    write_count: Cell<usize>,
    pub(super) fail_write: Cell<Option<usize>>,
    pub(super) expire_after_write: Cell<Option<usize>>,
}

impl World {
    pub(super) fn new() -> Self {
        Self {
            stored: RefCell::new(credential()),
            server: RefCell::new(None),
            server_revoked: Cell::new(false),
            writes: RefCell::new(Vec::new()),
            sends: RefCell::new(Vec::new()),
            reading: RefCell::new(Some(RecoveryClockReading {
                wall_time_ms: 1_900_000_000_000,
                continuous_time_ms: 100_000.0,
                boot_id: "boot-a".to_owned(),
            })),
            write_count: Cell::new(0),
            fail_write: Cell::new(None),
            expire_after_write: Cell::new(None),
        }
    }

    pub(super) fn advance(&self, elapsed: i64) {
        if let Some(reading) = self.reading.borrow_mut().as_mut() {
            reading.wall_time_ms += elapsed;
            reading.continuous_time_ms += elapsed as f64;
        }
    }

    pub(super) fn run(
        &self,
        answer: Answer,
    ) -> Result<Credentials, OwnedRefreshError<&'static str>> {
        let current = self.stored.borrow().clone();
        block_on(refresh_owned_credential(OwnedRefreshOptions {
            origin: ORIGIN,
            current: &current,
            clock: || ready(self.reading.borrow().clone()),
            write: |value: Credentials| {
                let count = self.write_count.get() + 1;
                self.write_count.set(count);
                if self.fail_write.get() == Some(count) {
                    return ready(Err("synthetic store failure"));
                }
                self.writes.borrow_mut().push(value.clone());
                *self.stored.borrow_mut() = value;
                if self.expire_after_write.get() == Some(count)
                    && let Some(reading) = self.reading.borrow_mut().as_mut()
                {
                    reading.wall_time_ms += REFRESH_SEND_BUDGET_MS;
                    reading.continuous_time_ms += REFRESH_SEND_BUDGET_MS as f64;
                }
                ready(Ok(()))
            },
            rotate: |mut value: Credentials, attempt: RefreshAttempt| {
                let key = attempt.idempotency_key.clone();
                self.sends.borrow_mut().push(attempt);
                let result = match answer {
                    Answer::Success | Answer::Transport | Answer::LateRefusal => {
                        if matches!(answer, Answer::LateRefusal) {
                            self.advance(60_001);
                        }
                        let now = self
                            .reading
                            .borrow()
                            .as_ref()
                            .expect("server clock")
                            .wall_time_ms;
                        let previous = self.server.borrow().clone();
                        let successor = match previous {
                            Some((original_key, successor, used_at))
                                if !self.server_revoked.get()
                                    && original_key == key
                                    && now - used_at <= 60_000 =>
                            {
                                Some(successor)
                            }
                            Some(_) => {
                                self.server_revoked.set(true);
                                None
                            }
                            None => {
                                value.grant.token.access_token = "access-8".to_owned();
                                value.grant.token.refresh_token = "refresh-8".to_owned();
                                value
                                    .grant
                                    .owner
                                    .as_mut()
                                    .expect("fixture owner")
                                    .generation += 1;
                                *self.server.borrow_mut() = Some((key, value.clone(), now));
                                Some(value)
                            }
                        };
                        match successor {
                            None => Err(RotationError::Refused(Box::new(ApiRefusal::new(
                                "reauth_required",
                                401,
                                None,
                                None,
                                RefusalContext::default(),
                            )))),
                            Some(_) if matches!(answer, Answer::Transport) => {
                                Err(RotationError::Transport)
                            }
                            Some(next) => Ok(next),
                        }
                    }
                    Answer::WrongOwner
                    | Answer::WrongGeneration
                    | Answer::SameToken
                    | Answer::WrongDevice
                    | Answer::WrongFloor => {
                        value.grant.token.refresh_token = "refresh-8".to_owned();
                        let owner = value.grant.owner.as_mut().expect("fixture owner");
                        owner.generation += 1;
                        match answer {
                            Answer::WrongOwner => owner.family_id = "another-family".to_owned(),
                            Answer::WrongGeneration => owner.generation += 1,
                            Answer::SameToken => {
                                value.grant.token.refresh_token = "refresh-7".to_owned();
                            }
                            Answer::WrongDevice => value.grant.device.id = "device-b".to_owned(),
                            Answer::WrongFloor => value.grant.writer_floor = Some(1),
                            Answer::Success
                            | Answer::Transport
                            | Answer::Refused(_, _)
                            | Answer::LateRefusal => unreachable!("outer match"),
                        }
                        Ok(value)
                    }
                    Answer::Refused(code, status) => Err(RotationError::Refused(Box::new(
                        ApiRefusal::new(code, status, None, None, RefusalContext::default()),
                    ))),
                };
                ready(result)
            },
        }))
    }
}

pub(super) fn state(value: &Credentials) -> Option<&str> {
    value.refresh_attempt.as_ref()?["state"].as_str()
}
