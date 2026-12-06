use account_core::accounts_gate::{
    Hint, SignInRoute, default_sign_in_route, service_accounts_open,
    set_test_service_accounts_open, sign_in_hint, sign_in_route,
};
use account_core::calls::outcome::{CallOutcome, Refusal};
use account_core::credential_owner::CredentialOwner;
use account_core::terminal_text::terminal_text;

#[test]
fn terminal_text_strips_vt_sequences_and_controls() {
    assert_eq!(terminal_text("\x1b[31mred\x1b[0m"), "red");
    assert_eq!(terminal_text("\u{9B}31mred\u{9B}0m"), "red");
    assert_eq!(terminal_text("\x1b]0;title\x1b\\body"), "body");
    assert_eq!(
        terminal_text("\x1b]8;;https://x.example\x07link\x1b]8;;\x07"),
        "link"
    );
    assert_eq!(terminal_text("a\nb\u{200D}c"), "abc");
    assert_eq!(
        terminal_text("https://x.example/\u{E0001}"),
        "https://x.example/"
    );
}

#[derive(Debug, PartialEq, Eq)]
struct TestRefusal {
    code: &'static str,
}

impl Refusal for TestRefusal {
    fn code(&self) -> &str {
        self.code
    }
}

#[test]
fn call_outcome_carries_value_or_refusal_code() {
    let ok: CallOutcome<u32, TestRefusal> = CallOutcome::ok(7);
    assert!(ok.is_ok());
    assert_eq!(ok.code(), None);
    let refused: CallOutcome<u32, TestRefusal> = CallOutcome::refused_with(TestRefusal {
        code: "device_limit",
    });
    assert!(!refused.is_ok());
    assert_eq!(refused.code(), Some("device_limit"));
}

fn owner() -> CredentialOwner {
    CredentialOwner {
        account_id: "acct_1".to_string(),
        device_id: "dev-1".to_string(),
        family_id: "fam_1".to_string(),
        generation: 3,
        owner_handle: "@jc".to_string(),
    }
}

#[test]
fn credential_owner_validation() {
    assert!(owner().validate().is_ok());
    let mut bad = owner();
    bad.account_id = "bad id".to_string();
    assert!(bad.validate().is_err());
    let mut zero = owner();
    zero.generation = 0;
    assert!(zero.validate().is_err());
    let mut largest = owner();
    largest.generation = 9_007_199_254_740_991;
    assert!(largest.validate().is_ok());
    largest.generation += 1;
    assert!(largest.validate().is_err());
    let mut spaced = owner();
    spaced.owner_handle = "has space".to_string();
    assert!(spaced.validate().is_err());
}

#[test]
fn same_stable_owner_ignores_generation() {
    let mut other = owner();
    other.generation = 9;
    assert!(owner().same_stable_owner(&other));
    other.device_id = "dev-2".to_string();
    assert!(!owner().same_stable_owner(&other));
}

#[test]
fn accounts_gate_route_and_hints() {
    assert!(!service_accounts_open());
    set_test_service_accounts_open(true);
    assert!(service_accounts_open());
    set_test_service_accounts_open(false);
    assert_eq!(sign_in_route(true), SignInRoute::Cli);
    assert_eq!(default_sign_in_route(), SignInRoute::Desktop);
    assert_eq!(
        sign_in_hint(Hint::First, SignInRoute::Cli),
        "Run omo login first."
    );
    assert!(sign_in_hint(Hint::Again, SignInRoute::Desktop).contains("desktop app"));
}
