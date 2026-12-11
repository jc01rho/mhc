use maho_cli::cli::host_command::*;

#[test]
fn drain_wait_accepts_numeric_forms_and_rejects_nonpositive_or_unsafe_values() {
    for (text, expected) in [
        (" 1e2 ", 100),
        ("0x20", 32),
        ("0o10", 8),
        ("0b11", 3),
        ("+3.0", 3),
        ("9007199254740991", 9_007_199_254_740_991),
    ] {
        let args = ["stop", "--drain", "--wait-ms", text].map(str::to_owned);
        assert_eq!(parse_host_args(&args).unwrap().wait_ms, Some(expected));
    }
    for text in ["0", "-1", "1.5", "0x+1", "9007199254740992", "Infinity"] {
        let args = ["stop", "--drain", "--wait-ms", text].map(str::to_owned);
        assert!(parse_host_args(&args).is_err(), "{text}");
    }
}

// senpi#6819: `--if-idle` is only for `stop --drain --instance <id>`.
#[test]
fn stop_if_idle_requires_drain_and_instance() {
    let refused = [
        vec!["stop", "--if-idle"],
        vec!["stop", "--drain", "--if-idle"],
        vec!["stop", "--instance", "g", "--if-idle"],
        vec!["ensure", "--drain", "--instance", "g", "--if-idle"],
        vec!["stop", "--drain", "--instance", "--if-idle"],
    ];
    for args in refused {
        let args: Vec<String> = args.into_iter().map(str::to_owned).collect();
        assert!(parse_host_args(&args).is_err(), "{args:?}");
    }
    let args = ["stop", "--drain", "--instance", "g", "--if-idle"].map(str::to_owned);
    let parsed = parse_host_args(&args).unwrap();
    assert!(parsed.if_idle && parsed.drain && parsed.instance_id.as_deref() == Some("g"));
}

#[test]
fn host_stop_cli_accepts_exponent_wait_and_rejects_zero() {
    let temp = tempfile::tempdir().unwrap();
    let socket = temp.path().join("absent.sock");
    for (wait, code) in [("1e2", 3), ("0", 2)] {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_mhc"));
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", temp.path())
            .env("MAHO_CODING_AGENT_DIR", temp.path().join("agent"))
            .current_dir(temp.path())
            .args(["host", "stop", "--drain", "--wait-ms", wait, "--socket"])
            .arg(&socket);
        #[cfg(windows)]
        {
            command.env("USERPROFILE", temp.path());
            if let Some(root) = std::env::var_os("SystemRoot") {
                command.env("SystemRoot", root);
            }
        }
        let output = command.output().unwrap();
        assert_eq!(output.status.code(), Some(code));
        if wait == "1e2" {
            let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(result["reason"], "unknown_owner");
        }
    }
}

#[test]
fn launch_spec_rejects_unported_extensions_for_ensure_and_handoff() {
    let temp = tempfile::tempdir().unwrap();
    let spec = temp.path().join("spec.json");
    std::fs::write(temp.path().join("arbitrary.ts"), "export default () => {};").unwrap();
    std::fs::write(temp.path().join("pi-ast-grep.ts"), "").unwrap();
    for subcommand in ["ensure", "handoff"] {
        std::fs::write(
            &spec,
            r#"{"spec_version":1,"core":{"session_runtime":"worker","multi_session":true,"extensions":["arbitrary.ts"]}}"#,
        )
        .unwrap();
        let args = [subcommand, "--launch-spec", spec.to_str().unwrap()].map(str::to_owned);
        let parsed = parse_host_args(&args).unwrap();
        let result =
            maho_cli::cli::host_request::build_host_request(&parsed, "unused.sock", temp.path());
        let Err(error) = result else {
            panic!("an unported extension must not start a host");
        };
        assert_eq!(error.exit_code(), 1);
        assert_eq!(error.payload()["reason"], "host_error");

        std::fs::write(
            &spec,
            r#"{"spec_version":1,"core":{"session_runtime":"worker","multi_session":true,"extensions":["pi-ast-grep.ts"]}}"#,
        )
        .unwrap();
        assert!(
            maho_cli::cli::host_request::build_host_request(&parsed, "unused.sock", temp.path())
                .is_ok()
        );
    }
}

#[test]
fn host_options_parse_and_last_policy_wins() {
    let args = [
        "ensure",
        "--json",
        "--policy",
        "never",
        "--socket",
        "--literal",
        "--force",
    ]
    .map(str::to_owned);
    let parsed = parse_host_args(&args).unwrap();
    assert_eq!(parsed.subcommand, HostSubcommand::Ensure);
    assert_eq!(parsed.policy, "never");
    assert_eq!(parsed.socket.as_deref(), Some("--literal"));
    assert!(parsed.force);
}
#[test]
fn host_missing_or_invalid_policy_is_error() {
    assert!(parse_host_args(&[]).is_err());
    assert!(
        parse_host_args(&[
            "ensure".to_owned(),
            "--policy".to_owned(),
            "invalid".to_owned()
        ])
        .is_err()
    );
}
// senpi v2026.10.27-2 host-command-args.ts: presenter flags (ensure/handoff only) and --rpc-key-root.
#[test]
fn presenter_flags_parse_only_for_ensure_and_handoff() {
    for sub in ["ensure", "handoff"] {
        let args = [
            sub,
            "--mcp-presenter-fd",
            "4",
            "--mcp-presenter-enforcement",
        ]
        .map(str::to_owned);
        let parsed = parse_host_args(&args).unwrap();
        assert_eq!(parsed.presenter_bootstrap_fd, Some(4));
        assert!(parsed.mcp_presenter_enforcement);
    }
    assert!(
        parse_host_args(&["status", "--mcp-presenter-enforcement"].map(str::to_owned)).is_err()
    );
    assert!(parse_host_args(&["ensure", "--mcp-presenter-fd", "3"].map(str::to_owned)).is_err());
    let parsed = parse_host_args(&["ensure".to_owned()]).unwrap();
    assert_eq!(parsed.presenter_bootstrap_fd, None);
    assert!(!parsed.mcp_presenter_enforcement);
}
#[test]
fn rpc_key_root_resolves_to_an_absolute_path_on_every_subcommand() {
    let parsed = parse_host_args(&["status", "--rpc-key-root", "keys"].map(str::to_owned)).unwrap();
    let root = parsed.key_root.expect("key root");
    assert!(std::path::Path::new(&root).is_absolute());
    assert!(root.ends_with("keys"));
    assert!(parse_host_args(&["status", "--rpc-key-root", "--json"].map(str::to_owned)).is_err());
    assert!(
        parse_host_args(&["status".to_owned()])
            .unwrap()
            .key_root
            .is_none()
    );
}
// senpi `runHostCommand`: request options ride the runner instead of being refused.
#[test]
fn request_options_carry_the_key_root_and_enforcement_to_the_runner() {
    let plain = parse_host_args(&["ensure".to_owned()]).unwrap();
    let options = maho_cli::cli::host_request::request_options(&plain);
    assert!(options.key_root.is_none() && !options.mcp_presenter_enforcement);
    assert!(options.presenter_bootstrap.is_none());
    let named = parse_host_args(
        &[
            "ensure",
            "--mcp-presenter-enforcement",
            "--rpc-key-root",
            "keys",
        ]
        .map(str::to_owned),
    )
    .unwrap();
    let options = maho_cli::cli::host_request::request_options(&named);
    assert!(options.mcp_presenter_enforcement);
    let root = options.key_root.expect("key root");
    assert!(root.is_absolute() && root.ends_with("keys"));
}
