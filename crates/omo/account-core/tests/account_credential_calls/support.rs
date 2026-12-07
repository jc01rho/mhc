use std::cell::RefCell;
use std::rc::Rc;

use account_core::calls::audit::{AuditLog, AuditOperation, AuditOutcome, Capability};
use account_core::protocol::Credentials;

pub const LATER: &str = "2026-12-31T00:00:00.000Z";
pub const EARLIER: &str = "2026-12-01T00:00:00.000Z";

pub fn credential(device: &str, expires_at: &str) -> Credentials {
    credential_with(device, expires_at, serde_json::json!({}))
}

pub fn credential_with(device: &str, expires_at: &str, extra: serde_json::Value) -> Credentials {
    let mut value = serde_json::json!({
        "accessToken": format!("access-canary-{device}"),
        "accessTokenExpiresAt": expires_at,
        "refreshToken": format!("refresh-canary-{device}"),
        "device": { "id": device, "name": format!("{device}-name") },
        "signingPrivateKey": format!("signing-canary-{device}"),
        "sealingPrivateKey": format!("sealing-canary-{device}"),
    });
    if let (Some(base), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        for (key, field) in extra {
            base.insert(key.clone(), field.clone());
        }
    }
    serde_json::from_value(value).expect("a credential")
}

pub type Records = Rc<RefCell<Vec<String>>>;

pub fn records() -> Records {
    Rc::new(RefCell::new(Vec::new()))
}

/// A custody log that writes its lines into `records`, each after `prefix`.
pub struct FakeLog {
    pub records: Records,
    pub prefix: &'static str,
    pub begin_recorded: bool,
    pub end_recorded: bool,
}

impl FakeLog {
    pub fn new(records: &Records) -> Self {
        Self::with_prefix(records, "")
    }

    pub fn with_prefix(records: &Records, prefix: &'static str) -> Self {
        Self {
            records: records.clone(),
            prefix,
            begin_recorded: true,
            end_recorded: true,
        }
    }
}

struct FakeOperation {
    records: Records,
    prefix: &'static str,
    capability: Capability,
    recorded: bool,
    end_recorded: bool,
}

impl AuditOperation for FakeOperation {
    fn recorded(&self) -> bool {
        self.recorded
    }

    fn end(self: Box<Self>, outcome: AuditOutcome, code: Option<&str>) -> bool {
        let line = match code {
            Some(code) => format!(
                "{}ended {} {} {code}",
                self.prefix,
                self.capability.as_str(),
                outcome.as_str()
            ),
            None => format!(
                "{}ended {} {}",
                self.prefix,
                self.capability.as_str(),
                outcome.as_str()
            ),
        };
        self.records.borrow_mut().push(line);
        self.end_recorded
    }
}

impl AuditLog for FakeLog {
    fn begin(&self, capability: Capability) -> Box<dyn AuditOperation> {
        self.records
            .borrow_mut()
            .push(format!("{}began {}", self.prefix, capability.as_str()));
        Box::new(FakeOperation {
            records: self.records.clone(),
            prefix: self.prefix,
            capability,
            recorded: self.begin_recorded,
            end_recorded: self.end_recorded,
        })
    }

    fn refused(&self, capability: Capability, code: &str) -> bool {
        self.records.borrow_mut().push(format!(
            "{}refused {} {code}",
            self.prefix,
            capability.as_str()
        ));
        true
    }
}
