//! senpi#3499: credential notices are marked seen only after the first frame holding them
//! was written, and a failed seen-record is shown too. Port of
//! test/suite/regressions/3448-tui-credential-notice.test.ts (the #3499 half).
use maho_ai::providers::faux::{
    FauxModelDefinition, RegisterFauxProviderOptions, faux_provider, faux_streams,
};
use maho_core::agent_session::{AgentSession, AgentSessionConfig};
use maho_core::model_runtime::{CreateModelRuntimeOptions, ModelRuntime};
use maho_core::settings_manager::{InMemorySettingsStorage, SettingsManager};
use maho_interactive::interactive_mode::{AuthNotices, InteractiveMode, InteractiveModeOptions};
use maho_interactive::theme::{ColorMode, Theme};
use maho_tui::tui::Component;
use maho_tui::utils::strip_terminal_sequences;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

struct TestEditorHost;
impl maho_tui::components::editor::EditorTuiHost for TestEditorHost {
    fn request_render(&self) {}
    fn terminal_rows(&self) -> usize {
        36
    }
}

fn theme() -> Theme {
    Theme::builtin("dark", ColorMode::Truecolor).expect("dark theme")
}

fn mode_with_notices(mark_seen: Box<dyn FnOnce() -> Vec<String> + Send>) -> InteractiveMode {
    let dir = tempfile::tempdir().expect("temp dir");
    let cwd = dir.path().to_string_lossy().into_owned();
    let provider = faux_provider(RegisterFauxProviderOptions {
        models: Some(vec![FauxModelDefinition {
            id: "faux-1".into(),
            ..Default::default()
        }]),
        ..Default::default()
    })
    .expect("faux provider");
    let initial_model = provider.get_model(Some("faux-1")).expect("faux-1");
    let streams = faux_streams(provider.core.clone());
    let stream_fn: maho_agent::types::StreamFn = Arc::new(move |model, context, options| {
        let mut context = context.clone();
        context.system_prompt = context.system_prompt.filter(|prompt| !prompt.is_empty());
        streams.stream_simple(model, &context, options.map(|options| options.simple))
    });
    let runtime = ModelRuntime::create_sync(CreateModelRuntimeOptions {
        models_path: Some(dir.path().join("models.json")),
        auth_path: Some(dir.path().join("auth.json")),
        providers: Some(vec![provider.provider.clone()]),
        ..Default::default()
    })
    .expect("runtime");
    let session = Arc::new(
        AgentSession::new(AgentSessionConfig {
            agent: maho_agent::Agent::new(maho_agent::AgentOptions {
                initial_state: Some(maho_agent::agent::PartialAgentState {
                    model: Some(initial_model),
                    ..Default::default()
                }),
                stream_fn: Some(stream_fn),
                ..Default::default()
            }),
            session_manager: maho_core::session_manager::SessionManager::in_memory(
                &cwd, None, None,
            ),
            settings_manager: SettingsManager::from_storage(
                Box::new(InMemorySettingsStorage::default()),
                false,
            ),
            cwd: cwd.clone(),
            agent_dir: Some(cwd),
            fallback_now: Some(Arc::new(|| 0.0)),
            retry_random: Some(Arc::new(|| 0.5)),
            scoped_models: Vec::new(),
            favorite_models: Vec::new(),
            flag_values: Default::default(),
            custom_tools: Vec::new(),
            model_runtime: Some(runtime),
            model_registry: None,
            uses_default_stream_function: Some(false),
            initial_active_tool_names: None,
            default_tool_names: None,
            eval_only_tool_names: None,
            allowed_tool_names: None,
            excluded_tool_names: None,
            base_tools_override: None,
            session_start_event: None,
            auto_title_sessions: Some(false),
        })
        .expect("session"),
    );
    drop(dir);
    InteractiveMode::new_with_options(
        session,
        theme(),
        Rc::new(TestEditorHost),
        InteractiveModeOptions {
            auth_notices: Some(AuthNotices {
                messages: vec![
                    "openrouter: an API key saved earlier is stored next to your OAuth login but is never used; the OAuth login stays in use."
                        .to_owned(),
                ],
                mark_seen: Some(mark_seen),
            }),
            ..Default::default()
        },
    )
}

fn rendered(mode: &mut InteractiveMode) -> String {
    mode.render(120)
        .iter()
        .map(|line| strip_terminal_sequences(line))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn credential_notices_are_marked_seen_only_after_the_frame_holding_them() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let failure =
        "Could not record which credential notices were shown (fixture): EACCES.".to_owned();
    let mut mode = mode_with_notices(Box::new(move || {
        seen.fetch_add(1, Ordering::SeqCst);
        vec![failure]
    }));

    mode.show_startup_warnings();
    // Shown, not yet seen: no frame holding the notice has been written.
    assert_eq!(calls.load(Ordering::SeqCst), 0);

    let frame = rendered(&mut mode);
    assert!(
        frame.contains("Warning: openrouter: an API key saved earlier"),
        "{frame}"
    );
    // Render only composed the frame; the effect is pended until the loop reports the
    // frame written (LOW 3): still not seen.
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    mode.after_frame_written();
    // Seen exactly once, after the painted frame holding the notice (senpi#3499).
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // The failed record is shown as a warning too (queued by the after-frame drain,
    // painted on the next frame), and mark_seen is not re-run.
    let frame = rendered(&mut mode);
    assert!(
        frame.contains(
            "Warning: Could not record which credential notices were shown (fixture): EACCES."
        ),
        "{frame}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
