use std::cell::RefCell;

use account_core::calls::audit::{AuditLog, AuditOperation, AuditOutcome, CallFailure, Capability};
use account_core::calls::outcome::CallOutcome;
use account_core::calls::store::{
    DedicatedStoreState, DisableMove, EnableMove, Storage, StoreDisabled, StoreEnabled, StorePort,
    StoreRefusal, StoreStatus, store_disable, store_enable, store_of, store_status,
};

struct Port {
    platform: &'static str,
    available: bool,
    state: DedicatedStoreState,
    enabled: bool,
    touched: RefCell<Vec<String>>,
}

impl Port {
    fn new(platform: &'static str, available: bool, state: DedicatedStoreState) -> Self {
        Self {
            platform,
            available,
            state,
            enabled: true,
            touched: RefCell::new(Vec::new()),
        }
    }
}

impl StorePort for Port {
    fn platform(&self) -> &str {
        self.platform
    }

    fn available(&self) -> Result<bool, CallFailure> {
        Ok(self.available)
    }

    fn status(&self) -> StoreStatus {
        StoreStatus {
            store: store_of(self.state),
            state: self.state,
            path: "/Users/x/Library/Application Support/omo/keychain".to_string(),
        }
    }

    fn enable(&self) -> Result<CallOutcome<StoreEnabled, StoreRefusal>, CallFailure> {
        self.touched.borrow_mut().push("enable".to_string());
        Ok(CallOutcome::ok(StoreEnabled {
            created: true,
            moved: EnableMove::Copied,
            login_leftover: false,
        }))
    }

    fn disable(
        &self,
        discard: bool,
    ) -> Result<CallOutcome<StoreDisabled, StoreRefusal>, CallFailure> {
        self.touched
            .borrow_mut()
            .push(format!("disable discard={discard}"));
        Ok(CallOutcome::ok(StoreDisabled {
            moved: DisableMove::Copied,
            erased: true,
            damaged_left_in_place: false,
        }))
    }
}

struct Silent;

impl AuditLog for Silent {
    fn begin(&self, _capability: Capability) -> Box<dyn AuditOperation> {
        Box::new(SilentOperation)
    }

    fn refused(&self, _capability: Capability, _code: &str) -> bool {
        true
    }
}

struct SilentOperation;

impl AuditOperation for SilentOperation {
    fn recorded(&self) -> bool {
        true
    }

    fn end(self: Box<Self>, _outcome: AuditOutcome, _code: Option<&str>) -> bool {
        true
    }
}

#[test]
fn an_active_store_is_omos_own_keychain_and_every_other_state_is_the_login_keychain() {
    assert_eq!(store_of(DedicatedStoreState::Active), Storage::Omo);
    assert_eq!(store_of(DedicatedStoreState::Inactive), Storage::Login);
    assert_eq!(store_of(DedicatedStoreState::Absent), Storage::Login);
    assert_eq!(Storage::Omo.as_str(), "omo");
    assert_eq!(Storage::Login.as_str(), "login");
}

#[test]
fn status_answers_the_store_the_state_and_the_path_without_touching_the_helper() {
    let port = Port::new("darwin", true, DedicatedStoreState::Inactive);
    let status = store_status(&port);
    assert_eq!(status.store, Storage::Login);
    assert_eq!(status.state, DedicatedStoreState::Inactive);
    assert!(status.path.ends_with("keychain"));
    assert!(port.touched.borrow().is_empty());
}

#[test]
fn off_a_mac_the_enable_is_refused_as_macos_only_and_the_helper_is_never_asked() {
    let port = Port::new("linux", true, DedicatedStoreState::Absent);
    let answer = store_enable(&port, Some(&Silent)).expect("answered");
    assert_eq!(answer.code(), Some("macos_only"));
    assert!(port.touched.borrow().is_empty());
}

#[test]
fn a_mac_without_the_helper_refuses_its_switches_as_helper_unavailable() {
    let port = Port::new("darwin", false, DedicatedStoreState::Absent);
    let enable = store_enable(&port, Some(&Silent)).expect("answered");
    assert_eq!(enable.code(), Some("helper_unavailable"));
    let disable = store_disable(&port, false, Some(&Silent)).expect("answered");
    assert_eq!(disable.code(), Some("helper_unavailable"));
    assert!(port.touched.borrow().is_empty());
}

#[test]
fn a_mac_with_the_helper_switches_and_answers_the_typed_fields() {
    let port = Port::new("darwin", true, DedicatedStoreState::Absent);
    let CallOutcome::Ok(audited) = store_enable(&port, Some(&Silent)).expect("enabled") else {
        panic!("enabled")
    };
    assert!(audited.value.created);
    assert_eq!(audited.value.moved, EnableMove::Copied);
    assert!(!audited.value.login_leftover);
    let CallOutcome::Ok(dis) = store_disable(&port, true, Some(&Silent)).expect("disabled") else {
        panic!("disabled")
    };
    assert_eq!(dis.value.moved, DisableMove::Copied);
    assert!(dis.value.erased);
    assert!(!dis.value.damaged_left_in_place);
    assert_eq!(
        *port.touched.borrow(),
        vec!["enable".to_string(), "disable discard=true".to_string()]
    );
}
