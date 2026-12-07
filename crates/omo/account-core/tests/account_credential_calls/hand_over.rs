use std::cell::RefCell;

use account_core::calls::audit::CallFailure;
use account_core::calls::hand_over::{
    Classified, Confirmation, HandOverDependencies, HandOverTo, HandOverWhat, PeerChannel,
    PeerDestination, PeerRef, TerminalDestination, TerminalRefusal, account_hand_over,
};
use account_core::calls::outcome::CallOutcome;
use account_core::protocol::Credentials;

use crate::support::{FakeLog, LATER, credential, credential_with, records};

fn destination() -> TerminalDestination {
    TerminalDestination {
        tty: "/dev/pts/3".to_string(),
        session_id: 4242,
        leader_pid: 4242,
        leader_started_at: "boot:1:1000".to_string(),
        host_identity: "linux:/usr/bin/alacritty".to_string(),
        host_pid: Some(4100),
        host_started_at: Some("boot:1:900".to_string()),
        uid: 1000,
    }
}

fn refusal(step: u8, reason: &str) -> TerminalRefusal {
    TerminalRefusal {
        step,
        reason: reason.to_string(),
        holder_class: None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Classify {
    Admitted,
    Refused,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Confirm {
    Confirmed,
    Refused,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Peer {
    Verified,
    Unverified,
}

struct Script {
    classify: Classify,
    confirm: Confirm,
    peer: Peer,
    stored: Option<Credentials>,
    begin_recorded: bool,
    end_recorded: bool,
}

struct World {
    order: RefCell<Vec<String>>,
    shown: RefCell<Vec<String>>,
    peer_writes: RefCell<Vec<String>>,
    records: crate::support::Records,
    script: Script,
}

fn world(script: Script) -> World {
    World {
        order: RefCell::new(Vec::new()),
        shown: RefCell::new(Vec::new()),
        peer_writes: RefCell::new(Vec::new()),
        records: records(),
        script,
    }
}

fn log(w: &World) -> FakeLog {
    let mut log = FakeLog::with_prefix(&w.records, "log.");
    log.begin_recorded = w.script.begin_recorded;
    log.end_recorded = w.script.end_recorded;
    log
}

fn call<'a>(
    w: &'a World,
    log: &'a FakeLog,
    to: &'a HandOverTo,
) -> CallOutcome<
    account_core::calls::hand_over::HandedOver,
    account_core::calls::hand_over::HandOverRefusal,
> {
    let classify = || {
        w.order.borrow_mut().push("terminal.classify".to_string());
        match w.script.classify {
            Classify::Refused => Classified::Refused(refusal(1, "x")),
            Classify::Admitted => Classified::Admitted(destination()),
        }
    };
    let confirm = |_admitted: &TerminalDestination| {
        w.order.borrow_mut().push("terminal.confirm".to_string());
        match w.script.confirm {
            Confirm::Refused => Confirmation::Refused(refusal(4, "code_wrong")),
            Confirm::Confirmed => Confirmation::Confirmed(destination()),
        }
    };
    let show = |text: &str| {
        w.order.borrow_mut().push("terminal.show".to_string());
        w.shown.borrow_mut().push(text.to_string());
        Ok(())
    };
    let open_peer = |peer: &PeerRef| {
        w.order.borrow_mut().push(format!("peer.open {}", peer.pid));
        match w.script.peer {
            Peer::Unverified => PeerChannel::Unverified {
                reason: "not_on_allowlist".to_string(),
            },
            Peer::Verified => PeerChannel::Verified {
                identity: PeerDestination {
                    executable_identity: "omo-desktop".to_string(),
                    pid: peer.pid,
                    started_at: peer.started_at.clone(),
                    allowlist_entry: "omo-desktop".to_string(),
                },
                write: Box::new(|text: &str| {
                    w.peer_writes.borrow_mut().push(text.to_string());
                    Ok(())
                }),
            },
        }
    };
    let read = || {
        w.order.borrow_mut().push("store.read".to_string());
        Ok(w.script.stored.clone())
    };
    let deps = HandOverDependencies {
        classify: &classify,
        confirm: &confirm,
        show: &show,
        open_peer: &open_peer,
        read: &read,
        custody: log,
    };
    account_hand_over(&deps, HandOverWhat::AccessToken, to).expect("the store answered")
}

fn stored() -> Credentials {
    credential("dev-a", LATER)
}

#[test]
fn given_an_admitted_terminal_and_the_right_code_then_the_order_is_classify_started_confirm_read_show_and_the_answer_holds_no_value()
 {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: Some(stored()),
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    let answer = call(&w, &log, &HandOverTo::Terminal);
    let CallOutcome::Ok(value) = answer else {
        panic!("delivered")
    };
    assert!(value.delivered);
    assert_eq!(value.device.id, "dev-a");
    assert_eq!(value.expires_at, LATER);
    assert_eq!(
        value.destination,
        account_core::calls::hand_over::Destination::Terminal(destination())
    );
    let order = w.order.borrow().clone();
    assert_eq!(
        order,
        vec![
            "terminal.classify".to_string(),
            "log.began account.credentials.handOver".to_string(),
            "terminal.confirm".to_string(),
            "store.read".to_string(),
            "terminal.show".to_string(),
        ]
    );
    assert!(w.shown.borrow().join("").contains("access-canary-dev-a"));
    assert!(
        !serde_json::to_string(&value)
            .expect("json")
            .contains("canary")
    );
    assert!(!order.join("\n").contains("canary"));
}

#[test]
fn given_an_admitted_terminal_then_the_started_record_follows_the_classification_and_precedes_the_confirmation()
 {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: Some(stored()),
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    call(&w, &log, &HandOverTo::Terminal);
    assert_eq!(
        *w.records.borrow(),
        vec![
            "log.began account.credentials.handOver".to_string(),
            "log.ended account.credentials.handOver ok".to_string()
        ]
    );
}

#[test]
fn given_a_terminal_record_that_cannot_be_written_after_the_delivery_then_the_answer_is_the_delivery()
 {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: Some(stored()),
        begin_recorded: true,
        end_recorded: false,
    });
    let log = log(&w);
    let answer = call(&w, &log, &HandOverTo::Terminal);
    let CallOutcome::Ok(value) = answer else {
        panic!("delivered")
    };
    assert!(value.delivered);
    assert_eq!(
        *w.records.borrow(),
        vec![
            "log.began account.credentials.handOver".to_string(),
            "log.ended account.credentials.handOver ok".to_string()
        ]
    );
}

#[test]
fn given_a_terminal_the_check_refuses_then_nothing_is_logged_as_started_and_the_store_is_never_read()
 {
    let w = world(Script {
        classify: Classify::Refused,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: Some(stored()),
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    let answer = call(&w, &log, &HandOverTo::Terminal);
    assert_eq!(answer.code(), Some("terminal_not_admitted"));
    assert_eq!(
        *w.records.borrow(),
        vec!["log.refused account.credentials.handOver terminal_not_admitted".to_string()]
    );
    assert!(w.shown.borrow().is_empty());
    assert!(!w.order.borrow().contains(&"store.read".to_string()));
}

#[test]
fn given_a_wrong_confirmation_code_then_the_store_is_never_read_and_nothing_is_shown() {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Refused,
        peer: Peer::Verified,
        stored: Some(stored()),
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    let answer = call(&w, &log, &HandOverTo::Terminal);
    let CallOutcome::Refused(account_core::calls::hand_over::HandOverRefusal::TerminalNotAdmitted(
        refusal,
    )) = answer
    else {
        panic!("refused")
    };
    assert_eq!(refusal.step, 4);
    assert_eq!(refusal.reason, "code_wrong");
    assert!(!w.order.borrow().contains(&"store.read".to_string()));
    assert!(!w.order.borrow().contains(&"terminal.show".to_string()));
    assert!(w.shown.borrow().is_empty());
}

#[test]
fn given_no_sign_in_stored_then_it_answers_signed_out_after_the_code_with_nothing_shown() {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: None,
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    let answer = call(&w, &log, &HandOverTo::Terminal);
    assert_eq!(answer.code(), Some("signed_out"));
    assert!(!w.order.borrow().contains(&"terminal.show".to_string()));
}

#[test]
fn given_a_verified_listed_peer_then_the_record_goes_to_that_channel_only_and_the_answer_names_the_peer()
 {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: Some(credential_with("dev-a", LATER, serde_json::json!({}))),
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    let to = HandOverTo::Peer(PeerRef {
        pid: 777,
        started_at: "boot:1:2000".to_string(),
    });
    let answer = call(&w, &log, &to);
    let CallOutcome::Ok(value) = answer else {
        panic!("delivered")
    };
    let order = w.order.borrow().clone();
    assert!(
        order.iter().position(|line| line == "peer.open 777")
            < order.iter().position(|line| line == "store.read")
    );
    assert!(!order.contains(&"terminal.classify".to_string()));
    assert_eq!(w.peer_writes.borrow().len(), 1);
    assert!(w.peer_writes.borrow()[0].contains("access-canary-dev-a"));
    assert_eq!(
        value.destination,
        account_core::calls::hand_over::Destination::Peer(PeerDestination {
            executable_identity: "omo-desktop".to_string(),
            pid: 777,
            started_at: "boot:1:2000".to_string(),
            allowlist_entry: "omo-desktop".to_string(),
        })
    );
    assert!(
        !serde_json::to_string(&value)
            .expect("json")
            .contains("canary")
    );
}

#[test]
fn given_a_peer_that_fails_verification_then_it_gets_nothing_and_the_store_is_never_read() {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Unverified,
        stored: Some(stored()),
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    let to = HandOverTo::Peer(PeerRef {
        pid: 777,
        started_at: "boot:1:2000".to_string(),
    });
    let answer = call(&w, &log, &to);
    assert_eq!(answer.code(), Some("peer_not_admitted"));
    assert!(!w.order.borrow().contains(&"store.read".to_string()));
    assert!(w.peer_writes.borrow().is_empty());
}

#[test]
fn given_a_started_record_that_cannot_be_written_then_the_store_is_never_read() {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: Some(stored()),
        begin_recorded: false,
        end_recorded: true,
    });
    let log = log(&w);
    let answer = call(&w, &log, &HandOverTo::Terminal);
    assert_eq!(answer.code(), Some("audit_unavailable"));
    assert!(!w.order.borrow().contains(&"store.read".to_string()));
}

#[test]
fn given_stored_credential_to_a_terminal_then_the_whole_record_is_shown_once_and_the_answer_still_holds_no_value()
 {
    let record = credential("dev-a", LATER);
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: Some(record.clone()),
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    let classify = || Classified::Admitted(destination());
    let confirm = |_: &TerminalDestination| Confirmation::Confirmed(destination());
    let show = |text: &str| {
        w.shown.borrow_mut().push(text.to_string());
        Ok(())
    };
    let open_peer = |_: &PeerRef| -> PeerChannel<'_> {
        PeerChannel::Unverified {
            reason: String::new(),
        }
    };
    let read = || Ok(Some(record.clone()));
    let deps = HandOverDependencies {
        classify: &classify,
        confirm: &confirm,
        show: &show,
        open_peer: &open_peer,
        read: &read,
        custody: &log,
    };
    let answer = account_hand_over(&deps, HandOverWhat::StoredCredential, &HandOverTo::Terminal)
        .expect("the store answered");
    assert!(answer.is_ok());
    assert_eq!(w.shown.borrow().len(), 1);
    let shown: serde_json::Value = serde_json::from_str(&w.shown.borrow()[0]).expect("json");
    assert_eq!(shown["refreshToken"], "refresh-canary-dev-a");
    assert!(
        !serde_json::to_string(&answer)
            .expect("json")
            .contains("canary")
    );
}

#[test]
fn given_a_read_that_fails_then_the_failure_is_returned_and_the_record_closed_as_failed() {
    let w = world(Script {
        classify: Classify::Admitted,
        confirm: Confirm::Confirmed,
        peer: Peer::Verified,
        stored: None,
        begin_recorded: true,
        end_recorded: true,
    });
    let log = log(&w);
    let classify = || Classified::Admitted(destination());
    let confirm = |_: &TerminalDestination| Confirmation::Confirmed(destination());
    let show = |_: &str| Ok(());
    let open_peer = |_: &PeerRef| -> PeerChannel<'_> {
        PeerChannel::Unverified {
            reason: String::new(),
        }
    };
    let read = || Err(CallFailure::KeychainLocked("locked".to_string()));
    let deps = HandOverDependencies {
        classify: &classify,
        confirm: &confirm,
        show: &show,
        open_peer: &open_peer,
        read: &read,
        custody: &log,
    };
    let error = account_hand_over(&deps, HandOverWhat::AccessToken, &HandOverTo::Terminal)
        .expect_err("locked");
    assert_eq!(error.code(), "credential_store_locked");
    assert_eq!(
        *w.records.borrow(),
        vec![
            "log.began account.credentials.handOver".to_string(),
            "log.ended account.credentials.handOver failed not_delivered".to_string()
        ]
    );
}
