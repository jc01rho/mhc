use std::cell::RefCell;
use std::collections::BTreeMap;

use account_core::browser::open_sign_in_browser;
use account_core::device_invite::{
    AccessTokenClaims, GrantSpendBody, InviteClaims, InviteMintBody, RedeemClaims,
    access_token_claims, device_invite_pattern, epoch_seconds, grant_spend_transcript,
    invite_issuer_pattern, invite_mint_transcript, invite_redeem_transcript, new_jti, sha256_hex,
};
use account_core::device_invite_refusal::{
    GrantRefusalCode, InviteRefusalDetail, grant_refusal_code, invite_refusal_detail,
};
use account_core::protocol::{MachineDevice, Platform};
use account_core::replace_device::{ReplaceOptions, decide_replace, earlier_device_label};
use base64::Engine;
use base64::engine::general_purpose::{URL_SAFE, URL_SAFE_NO_PAD};

const ISSUER: &str = "https://api.example.com";

fn claims() -> InviteClaims {
    InviteClaims {
        acc: "acc_1".to_string(),
        dev: "dev_1".to_string(),
        iat: 1_700_000_000,
        jti: "jti-1".to_string(),
    }
}

fn mint_body() -> InviteMintBody {
    InviteMintBody {
        signing_key: "sk".to_string(),
        platform: Platform::Linux,
        name: "box".to_string(),
    }
}

#[test]
fn the_mint_transcript_is_seven_lines_ending_in_the_body_digest() {
    let text = invite_mint_transcript(ISSUER, &claims(), &mint_body()).expect("printable");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(
        lines,
        vec![
            "omo-device-invite-mint/v1",
            ISSUER,
            "acc_1",
            "dev_1",
            "1700000000",
            "jti-1",
            sha256_hex("sk\nlinux\nbox").as_str(),
        ]
    );
    assert!(!text.ends_with('\n'));
}

#[test]
fn the_grant_spend_digest_keeps_an_empty_provider_line() {
    let body = GrantSpendBody {
        mint: mint_body(),
        grant: "g".to_string(),
        session: "s".to_string(),
        provider: None,
    };
    let text = grant_spend_transcript(ISSUER, &claims(), &body).expect("printable");
    assert!(text.starts_with("omo-enrollment-grant-spend/v1\n"));
    assert!(text.ends_with(&sha256_hex("sk\nlinux\nbox\ng\ns\n")));
}

#[test]
fn the_redeem_transcript_hashes_the_invite_and_leaves_an_empty_digest_line() {
    let redeem = RedeemClaims {
        invite: "dit1.a.b".to_string(),
        iat: 5,
        jti: "j".to_string(),
        machine_digest: None,
        signing_key: "sk".to_string(),
        sealing_key: "xk".to_string(),
    };
    let text = invite_redeem_transcript(ISSUER, &redeem).expect("printable");
    let lines: Vec<&str> = text.split('\n').collect();
    assert_eq!(lines.len(), 8);
    assert_eq!(lines[2], sha256_hex("dit1.a.b"));
    assert_eq!(lines[5], "");
}

#[test]
fn a_non_printable_transcript_line_is_refused() {
    let mut bad = claims();
    bad.jti = "line\nbreak".to_string();
    assert!(invite_mint_transcript(ISSUER, &bad, &mint_body()).is_err());
}

#[test]
fn invite_and_issuer_shapes() {
    assert!(device_invite_pattern().is_match(&format!("dit1.acct.{}", "A".repeat(43))));
    assert!(!device_invite_pattern().is_match("dit1.acct.short"));
    assert!(invite_issuer_pattern().is_match("https://api.example.com"));
    assert!(invite_issuer_pattern().is_match("http://127.0.0.1:8787/v1"));
    assert!(!invite_issuer_pattern().is_match("http://api.example.com"));
}

#[test]
fn jti_and_epoch_seconds() {
    let jti = new_jti().expect("random");
    assert_eq!(jti.len(), 32);
    assert!(
        jti.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    );
    assert_eq!(epoch_seconds(1_700_000_000_999), 1_700_000_000);
}

#[test]
fn access_token_claims_read_padded_and_unpadded_payloads() {
    let payload = br#"{"iss":"https://api.example.com","acc":"a1","dev":"","x":1}"#;
    for encoded in [URL_SAFE_NO_PAD.encode(payload), URL_SAFE.encode(payload)] {
        let claims = access_token_claims(&format!("h.{encoded}.sig"));
        assert_eq!(claims.iss.as_deref(), Some("https://api.example.com"));
        assert_eq!(claims.acc.as_deref(), Some("a1"));
        assert_eq!(claims.dev, None);
    }
    assert_eq!(access_token_claims("no-dots"), AccessTokenClaims::default());
    assert_eq!(access_token_claims("h.!!!.s"), AccessTokenClaims::default());
}

#[test]
fn invite_refusal_detail_keeps_only_well_shaped_fields() {
    let detail = invite_refusal_detail(&serde_json::json!({
        "reason": "enrollment_grant",
        "refusal": "Name Prefix",
        "namePrefix": "ci-",
        "used": 3.0,
        "limit": -1,
        "deviceId": "",
    }));
    assert_eq!(detail.reason.as_deref(), Some("enrollment_grant"));
    assert_eq!(detail.refusal, None);
    assert_eq!(detail.name_prefix.as_deref(), Some("ci-"));
    assert_eq!(detail.used, Some(3));
    assert_eq!(detail.limit, None);
    assert_eq!(detail.device_id, None);
    assert_eq!(
        invite_refusal_detail(&serde_json::Value::Null),
        InviteRefusalDetail::default()
    );
}

#[test]
fn grant_refusal_codes() {
    assert_eq!(
        grant_refusal_code(Some("expired")),
        Some(GrantRefusalCode::GrantExpired)
    );
    assert_eq!(
        grant_refusal_code(Some("not_spender")),
        Some(GrantRefusalCode::NotSpender)
    );
    assert_eq!(
        grant_refusal_code(Some("name_prefix")).map(|c| c.as_str()),
        Some("grant_name_prefix")
    );
    assert_eq!(grant_refusal_code(Some("other")), None);
    assert_eq!(grant_refusal_code(None), None);
}

#[test]
fn replace_decision_follows_flag_terminal_and_prompt() {
    let existing = MachineDevice {
        device_id: Some("d1".to_string()),
        device_name: Some("old-box".to_string()),
    };
    assert_eq!(earlier_device_label(&existing), " (old-box, id d1)");
    assert_eq!(earlier_device_label(&MachineDevice::default()), "");
    let logged = RefCell::new(Vec::<String>::new());
    let log = |line: &str| logged.borrow_mut().push(line.to_string());
    let no = |_: &str| false;
    let yes = |_: &str| true;
    let flag = ReplaceOptions {
        replace: true,
        interactive: false,
        confirm: &no,
        log: &log,
    };
    assert_eq!(decide_replace(&flag, &existing), Ok(true));
    let script = ReplaceOptions {
        replace: false,
        interactive: false,
        confirm: &yes,
        log: &log,
    };
    let refused = decide_replace(&script, &existing).expect_err("a script keeps the refusal");
    assert!(refused.message.contains("omo login --replace"));
    let ask = ReplaceOptions {
        replace: false,
        interactive: true,
        confirm: &no,
        log: &log,
    };
    assert_eq!(decide_replace(&ask, &existing), Ok(false));
    assert_eq!(logged.borrow().len(), 2);
}

#[test]
fn the_browser_opens_per_platform_with_an_allowlisted_environment() {
    let calls = RefCell::new(Vec::<(String, Vec<String>, BTreeMap<String, String>)>::new());
    let exec = |file: &str, args: &[&str], env: &BTreeMap<String, String>| {
        calls.borrow_mut().push((
            file.to_string(),
            args.iter().map(|a| a.to_string()).collect(),
            env.clone(),
        ));
        true
    };
    let env = |key: &str| match key {
        "PATH" => Some("/bin".to_string()),
        "DISPLAY" => Some(":0".to_string()),
        "SECRET_TOKEN" => Some("nope".to_string()),
        _ => None,
    };
    let no_display = |key: &str| (key == "PATH").then(|| "/bin".to_string());
    let url = "https://accounts.example.com/sign-in";
    assert!(open_sign_in_browser(url, &exec, "darwin", &env));
    assert!(open_sign_in_browser(url, &exec, "win32", &env));
    assert!(open_sign_in_browser(url, &exec, "linux", &env));
    assert!(!open_sign_in_browser(url, &exec, "linux", &no_display));
    assert!(!open_sign_in_browser(url, &exec, "freebsd", &env));
    let calls = calls.borrow();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].0, "/usr/bin/open");
    assert_eq!(
        calls[1].1,
        vec!["url.dll,FileProtocolHandler".to_string(), url.to_string()]
    );
    assert_eq!(calls[2].0, "xdg-open");
    assert_eq!(
        calls[0].2.keys().cloned().collect::<Vec<_>>(),
        vec!["DISPLAY", "PATH"]
    );
}

#[test]
fn windows_runs_rundll32_from_system32_when_system_root_is_drive_absolute() {
    let files = RefCell::new(Vec::<String>::new());
    let exec = |file: &str, _args: &[&str], _env: &BTreeMap<String, String>| {
        files.borrow_mut().push(file.to_string());
        true
    };
    let url = "https://accounts.example.com/sign-in";
    let rooted = |key: &str| (key == "SystemRoot").then(|| "C:\\Windows\\".to_string());
    let relative = |key: &str| (key == "SystemRoot").then(|| "Windows".to_string());
    let climbing = |key: &str| (key == "SystemRoot").then(|| "C:\\Windows\\..\\x".to_string());
    let none = |_: &str| -> Option<String> { None };
    for env in [
        &rooted as &dyn Fn(&str) -> Option<String>,
        &relative,
        &climbing,
        &none,
    ] {
        assert!(open_sign_in_browser(url, &exec, "win32", env));
    }
    assert_eq!(
        files.borrow().as_slice(),
        &[
            "C:\\Windows\\System32\\rundll32.exe".to_string(),
            "rundll32.exe".to_string(),
            "rundll32.exe".to_string(),
            "rundll32.exe".to_string(),
        ]
    );
}

#[test]
fn the_browser_opens_only_http_urls_and_honours_wayland() {
    let calls = RefCell::new(Vec::<String>::new());
    let exec = |file: &str, _args: &[&str], _env: &BTreeMap<String, String>| {
        calls.borrow_mut().push(file.to_string());
        true
    };
    let wayland = |key: &str| (key == "WAYLAND_DISPLAY").then(|| "wayland-0".to_string());
    let empty_display = |key: &str| (key == "DISPLAY").then(String::new);
    for bad in [
        "file:///etc/passwd",
        "-psn_0_1",
        "\\\\host\\share\\x.exe",
        "javascript:alert(1)",
        "https://a b.example",
        "https://example.com/\u{7}",
    ] {
        assert!(
            !open_sign_in_browser(bad, &exec, "linux", &wayland),
            "{bad}"
        );
    }
    assert!(calls.borrow().is_empty());
    assert!(open_sign_in_browser(
        "https://accounts.example.com/x",
        &exec,
        "linux",
        &wayland
    ));
    assert!(!open_sign_in_browser(
        "https://accounts.example.com/x",
        &exec,
        "linux",
        &empty_display
    ));
    assert_eq!(calls.borrow().as_slice(), &["xdg-open".to_string()]);
}

#[test]
fn optional_transcript_fields_land_in_their_lines() {
    let body = GrantSpendBody {
        mint: mint_body(),
        grant: "g".to_string(),
        session: "s".to_string(),
        provider: Some("github".to_string()),
    };
    let spend = grant_spend_transcript(ISSUER, &claims(), &body).expect("printable");
    assert!(spend.ends_with(&sha256_hex("sk\nlinux\nbox\ng\ns\ngithub")));
    let redeem = RedeemClaims {
        invite: "dit1.a.b".to_string(),
        iat: 5,
        jti: "j".to_string(),
        machine_digest: Some("abc123".to_string()),
        signing_key: "sk".to_string(),
        sealing_key: "xk".to_string(),
    };
    let text = invite_redeem_transcript(ISSUER, &redeem).expect("printable");
    assert_eq!(text.split('\n').nth(5), Some("abc123"));
}

#[test]
fn an_interactive_yes_replaces_and_empty_labels_are_left_out() {
    let log = |_: &str| {};
    let yes = |_: &str| true;
    let ask = ReplaceOptions {
        replace: false,
        interactive: true,
        confirm: &yes,
        log: &log,
    };
    assert_eq!(decide_replace(&ask, &MachineDevice::default()), Ok(true));
    let control_only = MachineDevice {
        device_id: Some("d1".to_string()),
        device_name: Some("\x1b[0m\u{200D}".to_string()),
    };
    assert_eq!(earlier_device_label(&control_only), " (id d1)");
    let both_empty = MachineDevice {
        device_id: Some(String::new()),
        device_name: Some(String::new()),
    };
    assert_eq!(earlier_device_label(&both_empty), "");
}

#[test]
fn refusal_counts_are_nonnegative_safe_integers() {
    let detail = invite_refusal_detail(&serde_json::json!({"used": 3.5, "limit": 0}));
    assert_eq!(detail.used, None);
    assert_eq!(detail.limit, Some(0));
    let max = 9_007_199_254_740_991_u64;
    let integers = invite_refusal_detail(&serde_json::json!({"used": max, "limit": max + 1}));
    assert_eq!(integers.used, Some(max));
    assert_eq!(integers.limit, None);
    let floats =
        invite_refusal_detail(&serde_json::json!({"used": max as f64, "limit": (max + 1) as f64}));
    assert_eq!(floats.used, Some(max));
    assert_eq!(floats.limit, None);
    let huge = invite_refusal_detail(&serde_json::json!({"used": 18446744073709551616.0_f64}));
    assert_eq!(huge.used, None);
}

#[test]
fn a_two_part_token_still_names_its_claims_like_upstream() {
    // upstream reads token.split(".")[1] without checking the segment count.
    let payload = URL_SAFE_NO_PAD.encode(br#"{"acc":"a1"}"#);
    assert_eq!(
        access_token_claims(&format!("h.{payload}")).acc.as_deref(),
        Some("a1")
    );
}
