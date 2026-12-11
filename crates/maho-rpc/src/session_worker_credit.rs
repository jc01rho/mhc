use crate::{session_worker_protocol::SESSION_WORKER_LIMITS, session_worker_signals::WorkerSignal};
#[cfg(test)]
use std::cell::RefCell;
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WorkerCreditError {
    #[error("{0}")]
    Denied(String),
    #[error("session_worker_credit_deadlock")]
    Deadlock,
    #[error("session_path_in_use")]
    PathInUse,
    #[error("session_reservation_limit")]
    ReservationLimit,
}
/// Which credit wait a call site makes (senpi#4696): every credit wait is bounded by the deadlock backstop, never by
/// the 5 s control wait. A waiting call site names itself, so a site that goes back to a shorter wait is one enum
/// variant away from the test that pins it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreditWaitSite {
    ExchangeSend,
    ReserveWriteSend,
    SessionExchange,
    SessionReserveWrite,
    WorkerExchange,
    /// A plain host request (`WorkerPort::request`): the 5 s control wait, not a credit wait.
    ControlRequest,
}

impl CreditWaitSite {
    pub const ALL: [CreditWaitSite; 6] = [
        CreditWaitSite::ExchangeSend,
        CreditWaitSite::ReserveWriteSend,
        CreditWaitSite::SessionExchange,
        CreditWaitSite::SessionReserveWrite,
        CreditWaitSite::WorkerExchange,
        CreditWaitSite::ControlRequest,
    ];

    pub fn bound_ms(self) -> u64 {
        let bound = match self {
            CreditWaitSite::ControlRequest => SESSION_WORKER_LIMITS.control_ms,
            _ => SESSION_WORKER_LIMITS.credit_deadlock_ms,
        };
        #[cfg(test)]
        CREDIT_WAIT_TRACE.with(|trace| trace.borrow_mut().push((self, bound)));
        bound
    }
}

#[cfg(test)]
thread_local! {
    static CREDIT_WAIT_TRACE: RefCell<Vec<(CreditWaitSite, u64)>> =
        const { RefCell::new(Vec::new()) };
}

/// The bounds the entry points asked for since the last call (test observation of the real wait path).
#[cfg(test)]
pub(crate) fn take_credit_wait_trace() -> Vec<(CreditWaitSite, u64)> {
    CREDIT_WAIT_TRACE.with(|trace| std::mem::take(&mut *trace.borrow_mut()))
}

/// Waits for the host's answer to a credit request, bounded by the site's deadlock backstop.
pub fn wait_for_credit(signal: &WorkerSignal, site: CreditWaitSite) -> i32 {
    signal.wait(std::time::Duration::from_millis(site.bound_ms()))
}
pub fn exchange(
    send: impl FnOnce(&WorkerSignal),
    denied_error: Option<&str>,
    signal: Option<WorkerSignal>,
) -> Result<(), WorkerCreditError> {
    let signal = signal.unwrap_or_default();
    send(&signal);
    let result = wait_for_credit(&signal, CreditWaitSite::ExchangeSend);
    match result {
        1 => Ok(()),
        2 => Err(WorkerCreditError::Denied(
            denied_error
                .unwrap_or("session_worker_output_denied")
                .into(),
        )),
        _ => Err(WorkerCreditError::Deadlock),
    }
}
pub fn reserve_write(send: impl FnOnce(&WorkerSignal)) -> Result<(), WorkerCreditError> {
    let signal = WorkerSignal::default();
    send(&signal);
    match wait_for_credit(&signal, CreditWaitSite::ReserveWriteSend) {
        1 => Ok(()),
        2 => Err(WorkerCreditError::PathInUse),
        3 => Err(WorkerCreditError::ReservationLimit),
        _ => Err(WorkerCreditError::Deadlock),
    }
}
/// Synchronous host credit for a session worker (senpi `createWorkerCredit`): every exchange
/// blocks the worker on its own wait signal, so the host answers before the worker touches a
/// writer, publishes output, or resizes a display.
pub struct WorkerCredit {
    send: Box<dyn Fn(crate::session_worker_protocol::SessionWorkerToHost) + Send + Sync>,
}
impl WorkerCredit {
    /// Blocks the worker until the host answers; a denial fails the worker with `denied_error`.
    pub fn exchange(
        &self,
        build: impl Fn(&WorkerSignal) -> crate::session_worker_protocol::SessionWorkerToHost,
        denied_error: Option<&str>,
        signal: Option<WorkerSignal>,
    ) -> Result<(), WorkerCreditError> {
        let signal = signal.unwrap_or_default();
        (self.send)(build(&signal));
        match wait_for_credit(&signal, CreditWaitSite::SessionExchange) {
            1 => Ok(()),
            2 => Err(WorkerCreditError::Denied(
                denied_error
                    .unwrap_or("session_worker_output_denied")
                    .into(),
            )),
            _ => Err(WorkerCreditError::Deadlock),
        }
    }
    /// Asks the host for a session-write grant on `path`; both denials are session-level
    /// failures the caller reports, never worker-fatal (senpi `installWriteReservation`).
    pub fn reserve_write(&self, path: &str) -> Result<(), WorkerCreditError> {
        let signal = WorkerSignal::default();
        (self.send)(
            crate::session_worker_protocol::SessionWorkerToHost::Reserve {
                path: path.into(),
                signal: signal.clone(),
            },
        );
        match wait_for_credit(&signal, CreditWaitSite::SessionReserveWrite) {
            1 => Ok(()),
            2 => Err(WorkerCreditError::PathInUse),
            3 => Err(WorkerCreditError::ReservationLimit),
            _ => Err(WorkerCreditError::Deadlock),
        }
    }
}
pub fn create_worker_credit(
    send: impl Fn(crate::session_worker_protocol::SessionWorkerToHost) + Send + Sync + 'static,
) -> WorkerCredit {
    WorkerCredit {
        send: Box::new(send),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        session_worker_protocol::SessionWorkerToHost, session_worker_protocol::SessionWriteGrant,
    };
    fn credit_answering(answer: SessionWriteGrant) -> WorkerCredit {
        create_worker_credit(move |message| {
            if let SessionWorkerToHost::Reserve { signal, .. } = &message {
                signal.acknowledge_grant(answer);
            }
        })
    }
    #[test]
    fn credit_exchange_builds_the_host_envelope_and_reports_denials() {
        let credit = create_worker_credit(|message| {
            if let SessionWorkerToHost::Reserve { signal, .. } = &message {
                signal.acknowledge(false);
            }
        });
        assert_eq!(
            credit.exchange(
                |signal| SessionWorkerToHost::Reserve {
                    path: "/s".into(),
                    signal: signal.clone()
                },
                None,
                None
            ),
            Err(WorkerCreditError::Denied(
                "session_worker_output_denied".into()
            ))
        );
        assert_eq!(
            credit.exchange(
                |signal| SessionWorkerToHost::Reserve {
                    path: "/s".into(),
                    signal: signal.clone()
                },
                Some("custom"),
                None
            ),
            Err(WorkerCreditError::Denied("custom".into()))
        );
    }
    #[test]
    fn credit_reserve_write_maps_grants_and_denials() {
        assert_eq!(
            credit_answering(SessionWriteGrant::Granted).reserve_write("/s"),
            Ok(())
        );
        assert_eq!(
            credit_answering(SessionWriteGrant::Conflict).reserve_write("/s"),
            Err(WorkerCreditError::PathInUse)
        );
        assert_eq!(
            credit_answering(SessionWriteGrant::Limit).reserve_write("/s"),
            Err(WorkerCreditError::ReservationLimit)
        );
    }
    #[test]
    fn generic_exchange_denies_conflict_and_treats_limit_as_deadlock() {
        assert_eq!(
            exchange(|signal| signal.acknowledge(false), None, None),
            Err(WorkerCreditError::Denied(
                "session_worker_output_denied".into()
            ))
        );
        assert_eq!(
            exchange(
                |signal| signal.acknowledge_grant(SessionWriteGrant::Limit),
                None,
                None
            ),
            Err(WorkerCreditError::Deadlock)
        );
    }

    /// senpi#4696: a credit wait that is never answered is the deadlock backstop, not the 5 s control wait: the
    /// bound sits far past any real host stall so a merely stalled host only delays the answer.
    #[test]
    fn every_credit_wait_entry_point_asks_for_the_deadlock_backstop() {
        let _ = take_credit_wait_trace();
        let _ = exchange(
            |signal: &WorkerSignal| signal.acknowledge_grant(SessionWriteGrant::Granted),
            None,
            None,
        );
        let _ = reserve_write(|signal| signal.acknowledge_grant(SessionWriteGrant::Granted));
        let credit = credit_answering(SessionWriteGrant::Granted);
        let _ = credit.exchange(
            |signal| SessionWorkerToHost::Reserve {
                path: "/s".into(),
                signal: signal.clone(),
            },
            None,
            None,
        );
        let _ = credit.reserve_write("/s");
        assert_eq!(
            take_credit_wait_trace(),
            [
                (
                    CreditWaitSite::ExchangeSend,
                    SESSION_WORKER_LIMITS.credit_deadlock_ms
                ),
                (
                    CreditWaitSite::ReserveWriteSend,
                    SESSION_WORKER_LIMITS.credit_deadlock_ms
                ),
                (
                    CreditWaitSite::SessionExchange,
                    SESSION_WORKER_LIMITS.credit_deadlock_ms
                ),
                (
                    CreditWaitSite::SessionReserveWrite,
                    SESSION_WORKER_LIMITS.credit_deadlock_ms
                ),
            ]
        );
    }

    /// A site added to the enum but left out of `ALL` would escape the per-site check above.
    #[test]
    fn the_site_list_names_every_variant() {
        let named = [
            CreditWaitSite::ExchangeSend,
            CreditWaitSite::ReserveWriteSend,
            CreditWaitSite::SessionExchange,
            CreditWaitSite::SessionReserveWrite,
            CreditWaitSite::WorkerExchange,
            CreditWaitSite::ControlRequest,
        ];
        assert_eq!(named, CreditWaitSite::ALL);
        for site in named {
            let expected = if site == CreditWaitSite::ControlRequest {
                SESSION_WORKER_LIMITS.control_ms
            } else {
                SESSION_WORKER_LIMITS.credit_deadlock_ms
            };
            assert_eq!(site.bound_ms(), expected);
        }
        assert_eq!(
            WorkerCreditError::Deadlock.to_string(),
            "session_worker_credit_deadlock"
        );
    }
    #[test]
    fn reservation_denials_are_domain_failures() {
        assert_eq!(
            reserve_write(|signal| signal.acknowledge_grant(SessionWriteGrant::Limit)),
            Err(WorkerCreditError::ReservationLimit)
        );
        assert_eq!(
            reserve_write(|signal| signal.acknowledge(false)),
            Err(WorkerCreditError::PathInUse)
        );
        assert_eq!(reserve_write(|signal| signal.acknowledge(true)), Ok(()));
    }
}
