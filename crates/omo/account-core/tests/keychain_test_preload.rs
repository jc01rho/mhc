use account_core::keychain_helper::{
    TEST_RUN_MARK, current_test_run, guard_helper_under_test, under_test_run,
};

#[test]
fn this_test_binary_is_a_test_run() {
    assert!(current_test_run());
}

#[test]
fn a_test_file_name_marks_a_run_but_an_ordinary_program_does_not() {
    let cases = [
        ("/repo/packages/account-core/src/calls/store.test.ts", true),
        ("/repo/x.spec.mjs", true),
        ("/repo/x.test.cjs", true),
        ("/repo/x.test.mts", true),
        ("/repo/x.spec.jsx", true),
        ("/usr/local/lib/node_modules/omo-ai/launcher/main.js", false),
        ("/opt/omo-ai/omo-native", false),
        ("/repo/x.test.json", false),
        ("/repo/x.tests.ts", false),
    ];
    for (main, expected) in cases {
        assert_eq!(under_test_run(main, false, None), expected, "main {main:?}");
    }
}

#[test]
fn the_environment_mark_and_an_injected_secret_store_each_mark_a_test_run() {
    assert!(under_test_run("/opt/omo-ai/omo-native", false, Some("1")));
    assert!(!under_test_run("/opt/omo-ai/omo-native", false, Some("0")));
    assert!(under_test_run("/opt/omo-ai/omo-native", true, None));
}

#[test]
fn a_port_without_an_injected_spawner_is_refused_inside_a_test_run() {
    let error = guard_helper_under_test("account.store", false).expect_err("refused");
    assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
    let message = error.to_string();
    assert!(message.contains("account.store"), "message {message:?}");
    assert!(message.contains(TEST_RUN_MARK) || message.contains("test run"));
}

#[test]
fn a_port_with_an_injected_spawner_resolves_inside_a_test_run() {
    guard_helper_under_test("a test port", true).expect("an injected spawner is allowed");
}
