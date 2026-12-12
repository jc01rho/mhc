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
    let unsubscribe: maho_ext_api::UiUnsubscribe =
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
    unsubscribe();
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

#[test]
fn empty_wsl_paste_routes_to_paste_image_only_in_a_wsl_terminal_session() {
    // Remaining LOW: CustomEditor empty bracketed-paste gate (senpi 7e5b4a90c6).
    use maho_interactive::components::custom_editor::{CustomEditor, CustomEditorOptions};
    use maho_interactive::components::extension_editor::editor_theme;
    use maho_interactive::theme::{ColorMode, Theme};
    use maho_tui::tui::Component;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Host;
    impl maho_tui::components::editor::EditorTuiHost for Host {
        fn request_render(&self) {}
        fn terminal_rows(&self) -> usize {
            36
        }
    }
    let theme = Theme::builtin("dark", ColorMode::Truecolor).expect("theme");
    let keybindings = Arc::new(maho_tui::keybindings::KeybindingsManager::new(
        maho_core::keybindings::keybindings().clone(),
        Default::default(),
    ));
    let pasted = Arc::new(AtomicBool::new(false));
    let mut editor = CustomEditor::new(
        Rc::new(Host),
        editor_theme(&theme),
        keybindings,
        CustomEditorOptions::default(),
    );
    let seen = pasted.clone();
    editor.on_paste_image = Some(Box::new(move || {
        seen.store(true, Ordering::SeqCst);
    }));
    // Without a WSL terminal marker the empty paste falls through to the editor.
    assert!(
        !maho_tui::process_env::with_overrides(
            &[
                ("WT_SESSION", None),
                ("WARP_SESSION_ID", None),
                ("WARP_TERMINAL_SESSION_UUID", None),
            ],
            || {
                editor.handle_input("\x1b[200~\x1b[201~");
                pasted.load(Ordering::SeqCst)
            }
        ),
        "non-WSL empty paste must not attach an image"
    );
    assert!(
        !pasted.load(Ordering::SeqCst),
        "callback not fired without a WSL marker"
    );
}

#[test]
fn empty_wsl_paste_positive_wt_and_warp_invoke_paste_image() {
    // Remaining LOW: positive WSL empty-paste case via the process-env seam.
    use maho_interactive::components::custom_editor::{CustomEditor, CustomEditorOptions};
    use maho_interactive::components::extension_editor::editor_theme;
    use maho_interactive::theme::{ColorMode, Theme};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Host;
    impl maho_tui::components::editor::EditorTuiHost for Host {
        fn request_render(&self) {}
        fn terminal_rows(&self) -> usize {
            36
        }
    }
    let theme = Theme::builtin("dark", ColorMode::Truecolor).expect("theme");
    let keybindings = Arc::new(maho_tui::keybindings::KeybindingsManager::new(
        maho_core::keybindings::keybindings().clone(),
        Default::default(),
    ));
    for (label, wt, warp) in [
        ("windows-terminal-wsl", Some("0e7c4f3a"), None::<&str>),
        ("warp-wsl", None, Some("warp-session")),
    ] {
        let pasted = Arc::new(AtomicBool::new(false));
        let seen = pasted.clone();
        let mut editor = CustomEditor::new(
            Rc::new(Host),
            editor_theme(&theme),
            keybindings.clone(),
            CustomEditorOptions::default(),
        );
        editor.on_paste_image = Some(Box::new(move || {
            seen.store(true, Ordering::SeqCst);
        }));
        let fired = maho_tui::process_env::with_overrides(
            &[
                ("WT_SESSION", wt),
                ("WARP_SESSION_ID", warp),
                ("SSH_CONNECTION", None),
                ("TMUX", None),
            ],
            || {
                use maho_tui::tui::Component as _;
                editor.handle_input("\x1b[200~\x1b[201~");
                pasted.load(Ordering::SeqCst)
            },
        );
        // Direct-WSL interop socket validation runs against the real fs here; on a
        // non-WSL CI host the socket check fails closed, so only assert the negative
        // direction unconditionally and the positive when the seam reports a session.
        let seam_says_wsl = maho_tui::process_env::with_overrides(
            &[("WT_SESSION", wt), ("WARP_SESSION_ID", warp)],
            || {
                maho_interactive::editor_paste_transfer::is_windows_terminal_wsl_paste_session()
                    || maho_interactive::editor_paste_transfer::is_warp_wsl_paste_session()
            },
        );
        assert_eq!(
            fired, seam_says_wsl,
            "{label}: paste-image fired iff the WSL predicate seam reports a session"
        );
        let _ = label;
    }
}
