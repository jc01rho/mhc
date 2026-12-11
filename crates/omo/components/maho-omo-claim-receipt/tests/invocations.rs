//! Port of `claim-receipt/invocations.test.ts`.

use maho_omo_claim_receipt::invocations::{InvokedKind, invoked_kinds};

const PREVIOUSLY_RECOGNISED: &[(&str, InvokedKind)] = &[
    ("bun test", InvokedKind::Test),
    ("bun run test", InvokedKind::Test),
    ("vitest run", InvokedKind::Test),
    ("jest --ci", InvokedKind::Test),
    ("pytest -q", InvokedKind::Test),
    ("cargo test", InvokedKind::Test),
    ("go test ./...", InvokedKind::Test),
    ("deno test", InvokedKind::Test),
    ("playwright test", InvokedKind::Test),
    ("npm test", InvokedKind::Test),
    ("npm run test", InvokedKind::Test),
    ("pnpm test", InvokedKind::Test),
    ("pnpm run test", InvokedKind::Test),
    ("yarn test", InvokedKind::Test),
    ("yarn run test", InvokedKind::Test),
    ("bun run test:senpi", InvokedKind::Test),
    ("gh pr checks 12", InvokedKind::Test),
    ("vp test", InvokedKind::Test),
    ("vp run --filter server test", InvokedKind::Test),
    ("tsc --noEmit", InvokedKind::Typecheck),
    ("tsgo --noEmit -p x", InvokedKind::Typecheck),
    ("bun run typecheck", InvokedKind::Typecheck),
    ("bun run type-check", InvokedKind::Typecheck),
    ("mypy src", InvokedKind::Typecheck),
    ("pyright", InvokedKind::Typecheck),
    ("cargo check", InvokedKind::Typecheck),
    ("biome check .", InvokedKind::Lint),
    ("eslint .", InvokedKind::Lint),
    ("oxlint", InvokedKind::Lint),
    ("ruff check", InvokedKind::Lint),
    ("cargo clippy", InvokedKind::Lint),
    ("bun run lint", InvokedKind::Lint),
    ("bun build src/index.ts", InvokedKind::Build),
    ("cargo build", InvokedKind::Build),
    ("go build ./...", InvokedKind::Build),
    ("vite build", InvokedKind::Build),
    ("next build", InvokedKind::Build),
    ("bun run build", InvokedKind::Build),
    ("npm run build", InvokedKind::Build),
    ("pnpm run build:senpi-plugin", InvokedKind::Build),
    ("yarn run build", InvokedKind::Build),
    (
        "bun packages/omo-senpi/scripts/qa/claim-receipt-e2e.mjs out",
        InvokedKind::Run,
    ),
    ("node scripts/qa/drive.mjs --self-test", InvokedKind::Run),
];

#[test]
fn every_previously_recognised_form_is_still_read_as_its_kind() {
    for (command, kind) in PREVIOUSLY_RECOGNISED {
        let kinds = invoked_kinds(command, 0);
        assert!(
            kinds.contains(kind),
            "{command} should still invoke {}, got {kinds:?}",
            kind.as_str()
        );
    }
}

#[test]
fn vp_check_covers_both_typecheck_and_lint() {
    assert_eq!(
        invoked_kinds("vp check", 0),
        vec![InvokedKind::Typecheck, InvokedKind::Lint]
    );
}

#[test]
fn bun_check_is_a_typecheck_and_bun_run_check_stays_a_script_lookup() {
    assert_eq!(invoked_kinds("bun check", 0), vec![InvokedKind::Typecheck]);
    assert_eq!(
        invoked_kinds("bun check --no-script --all -p tsconfig.json", 0),
        vec![InvokedKind::Typecheck]
    );
    assert!(
        invoked_kinds("cd w && bun check -p a && bun check -p b", 0)
            .contains(&InvokedKind::Typecheck)
    );
    assert_eq!(
        invoked_kinds("bun run check", 0),
        invoked_kinds("npm run check", 0)
    );
}

/// omo aad1face3c (#11782): plain `bun check` is a typecheck only without a
/// `check` script; `--no-script` always is; with a script it reads as `bun run check`.
#[test]
fn plain_bun_check_is_typecheck_only_without_a_check_script() {
    use maho_omo_claim_receipt::invocations::{ProjectScripts, invoked_kinds_with};
    let with_script = ProjectScripts {
        has_check_script: true,
    };
    let without_script = ProjectScripts {
        has_check_script: false,
    };
    assert_eq!(
        invoked_kinds_with("bun check", without_script, 0),
        vec![InvokedKind::Typecheck]
    );
    assert_eq!(
        invoked_kinds_with("bun check -p a", without_script, 0),
        vec![InvokedKind::Typecheck]
    );
    for project in [with_script, without_script] {
        assert_eq!(
            invoked_kinds_with("bun check --no-script --all -p tsconfig.json", project, 0),
            vec![InvokedKind::Typecheck]
        );
        assert!(
            invoked_kinds_with("cd w && bun check --no-script -p a", project, 0)
                .contains(&InvokedKind::Typecheck)
        );
    }
    // Bun runs the project's `check` script for a plain `bun check`.
    assert_eq!(
        invoked_kinds_with("bun check", with_script, 0),
        invoked_kinds_with("bun run check", with_script, 0)
    );
    assert!(!invoked_kinds_with("bun check", with_script, 0).contains(&InvokedKind::Typecheck));
    // ssh recursion must not inherit the local project's check script: the
    // remote host's project is unknown, so remote `bun check` is a typecheck.
    assert_eq!(
        invoked_kinds_with("ssh host bun check", with_script, 0),
        vec![InvokedKind::Typecheck]
    );
}

/// omo aad1face3c: the session project's manifest decides the receipt.
#[test]
fn project_scripts_reads_the_nearest_manifest() {
    use maho_omo_claim_receipt::runtime::project_scripts;
    let base = std::env::temp_dir().join(format!(
        "claim-receipt-project-scripts-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).expect("mkdir");
    assert!(!project_scripts(&base).has_check_script);
    std::fs::write(
        base.join("package.json"),
        r#"{"scripts":{"check":"bun run lint && bun test"}}"#,
    )
    .expect("manifest");
    assert!(project_scripts(&base).has_check_script);
    let nested = base.join("a/b");
    std::fs::create_dir_all(&nested).expect("mkdir nested");
    assert!(
        project_scripts(&nested).has_check_script,
        "nearest manifest at or above cwd wins"
    );
    std::fs::write(
        base.join("package.json"),
        r#"{"scripts":{"test":"bun test"}}"#,
    )
    .expect("manifest without check");
    assert!(!project_scripts(&base).has_check_script);
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn the_remote_command_of_ssh_is_parsed() {
    assert_eq!(
        invoked_kinds(
            "ssh -o BatchMode=yes -p 22 studio-mac 'cd w && bun test x'",
            0
        ),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("ssh host cd w '&&' tsgo --noEmit", 0),
        vec![InvokedKind::Typecheck]
    );
    assert_eq!(invoked_kinds("ssh host uptime", 0), Vec::new());
}

#[test]
fn command_substitution_subshells_and_loop_keywords_reach_the_check() {
    assert_eq!(
        invoked_kinds(
            "for i in 1 2; do out=$(gh pr checks 213 --repo o/r 2>/dev/null); done",
            0
        ),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("(cd w && bun test x)", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("if bun run typecheck; then echo ok; fi", 0),
        vec![InvokedKind::Typecheck]
    );
}

#[test]
fn value_taking_wrapper_flags_ssh_separators_backticks_and_here_strings_do_not_hide_the_check() {
    assert_eq!(
        invoked_kinds("env -u FOO bun test x", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("sudo -u bob bun test x", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("ssh host -- bun test x", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(invoked_kinds("x=`bun test x`", 0), vec![InvokedKind::Test]);
    assert_eq!(
        invoked_kinds("read a <<< foo\nbun test x", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("echo \"<<EOF\"\nbun test x", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("env -S 'bun test x'", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("sudo -c cls -R /root bun test x", 0),
        vec![InvokedKind::Test]
    );
    assert!(
        !invoked_kinds("cat > f <<'EOF' # it's the script\nbun test x\nEOF", 0)
            .contains(&InvokedKind::Test)
    );
    assert_eq!(
        invoked_kinds("echo hi # it's a note\nbun test x", 0),
        vec![InvokedKind::Test]
    );
}

#[test]
fn ci_status_readouts_count_as_test_runs() {
    assert_eq!(
        invoked_kinds("gh run view 123 --log-failed", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("gh run watch 123", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(
        invoked_kinds("gh pr view 9 --json statusCheckRollup", 0),
        vec![InvokedKind::Test]
    );
    assert_eq!(invoked_kinds("gh pr view 9 --json state", 0), Vec::new());
}
