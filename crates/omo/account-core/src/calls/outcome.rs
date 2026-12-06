//! omo `packages/account-core/src/calls/outcome.ts`: `CallOutcome` — what an account call
//! answers: its value, or a refusal whose `code` is one of that call's own closed set.

/// A refusal type: its closed set of `code`s.
pub trait Refusal {
    fn code(&self) -> &str;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallOutcome<Value, R: Refusal> {
    Ok(Value),
    Refused(R),
}

impl<Value, R: Refusal> CallOutcome<Value, R> {
    pub fn ok(value: Value) -> Self {
        Self::Ok(value)
    }

    pub fn refused_with(refusal: R) -> Self {
        Self::Refused(refusal)
    }

    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok(_))
    }

    /// The refusal `code`, or `None` when the call answered with a value.
    pub fn code(&self) -> Option<&str> {
        match self {
            Self::Ok(_) => None,
            Self::Refused(r) => Some(r.code()),
        }
    }
}
