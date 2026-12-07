//! omo `packages/account-core/src/accounts-gate.ts`: the one switch for OmO service accounts
//! (#10262) and the sign-in route/hints keyed on it (#11379, #13265 C11).

use std::sync::atomic::{AtomicBool, Ordering};

/// Set to true when accounts open to everyone.
pub const SERVICE_ACCOUNTS_OPEN: bool = false;

static TEST_OPEN: AtomicBool = AtomicBool::new(false);

/// The in-process test hook (`Symbol.for("omo.test.serviceAccountsOpen")`): the sign-in
/// suites open the commands through this; no env var, flag or config reaches it.
#[doc(hidden)]
pub fn set_test_service_accounts_open(open: bool) {
    TEST_OPEN.store(open, Ordering::Relaxed);
}

pub fn service_accounts_open() -> bool {
    SERVICE_ACCOUNTS_OPEN || TEST_OPEN.load(Ordering::Relaxed)
}

/// Where this computer signs in to OmO: the desktop app (whose sign-in the CLI shares
/// through `omo account adopt`), or `omo login` in a terminal while accounts are closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SignInRoute {
    Cli,
    Desktop,
}

pub fn sign_in_route(open: bool) -> SignInRoute {
    if open {
        SignInRoute::Cli
    } else {
        SignInRoute::Desktop
    }
}

pub fn default_sign_in_route() -> SignInRoute {
    sign_in_route(service_accounts_open())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    First,
    Again,
}

/// A closed hint names both routes, so no message sends a person to a command that refuses.
pub fn sign_in_hint(when: Hint, route: SignInRoute) -> &'static str {
    match (route, when) {
        (SignInRoute::Cli, Hint::First) => "Run omo login first.",
        (SignInRoute::Cli, Hint::Again) => "Sign in again with omo login.",
        (SignInRoute::Desktop, Hint::First) => {
            "Sign in from the OmO desktop app on this computer, or run omo login in a terminal on a computer without it."
        }
        (SignInRoute::Desktop, Hint::Again) => {
            "Sign in again from the OmO desktop app on this computer, or run omo login in a terminal."
        }
    }
}
