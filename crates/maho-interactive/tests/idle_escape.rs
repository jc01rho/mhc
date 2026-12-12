use maho_ext_api::{ExtensionUi, IdleEscapeHandler};
use maho_tui::tui::Component;
use std::sync::{Arc, Mutex};

fn native() -> (
    maho_interactive::interactive_mode::InteractiveMode,
    tempfile::TempDir,
) {
    let (mode, directory, _session) =
        super::runtime35_native::native_mode_with_session_and_provider_retaining_session(
            None,
            |cwd| maho_core::session_manager::SessionManager::in_memory(cwd, None, None),
            "faux",
            "faux-1",
            false,
        );
    (mode, directory)
}

#[tokio::test]
async fn real_ui_idle_escape_consumes_before_double_escape_and_clears_on_reset() {
    // Gate M9: real InteractiveExtensionUi storage/consume/reset + handle_escape priority.
    let (mut mode, _directory) = native();
    let consumed = Arc::new(Mutex::new(false));
    let flag = consumed.clone();
    let handler: IdleEscapeHandler = Arc::new(move || {
        *flag.lock().unwrap() = true;
        true
    });
    <_ as ExtensionUi>::on_idle_escape(&*mode.extension_ui, handler)
        .expect("idle escape registration")
        .expect("Some unsubscribe from the real TUI UI");

    // First Escape at the idle empty editor: consumed by the handler, no double-escape armed.
    mode.handle_input_at("\x1b", 1_000);
    assert!(*consumed.lock().unwrap(), "real handler consumed the key");
    let rendered = mode.render(80).join("\n");
    assert!(
        !rendered.contains("tree"),
        "no double-escape tree action fired: {rendered}"
    );

    // After reset (session invalidate clears handlers), Escape no longer consumes.
    mode.extension_ui.reset_before_session_invalidate();
    *consumed.lock().unwrap() = false;
    mode.handle_input_at("\x1b", 2_000);
    assert!(!*consumed.lock().unwrap(), "reset cleared the idle handler");
}

#[test]
fn idle_escape_unsubscribe_removes_only_that_handler() {
    let (mode, _directory) = native();
    let hits = Arc::new(Mutex::new(0_u32));
    let first_hits = hits.clone();
    let unsubscribe = <_ as ExtensionUi>::on_idle_escape(
        &*mode.extension_ui,
        Arc::new(move || {
            *first_hits.lock().unwrap() += 1;
            true
        }),
    )
    .expect("registration")
    .expect("Some unsubscribe");
    assert!(mode.extension_ui.consume_idle_escape());
    assert_eq!(*hits.lock().unwrap(), 1);
    unsubscribe();
    assert!(!mode.extension_ui.consume_idle_escape());
    assert_eq!(*hits.lock().unwrap(), 1);
}
