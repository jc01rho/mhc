//! Registered-handler guidance test (omo fa01619240): the component's
//! before_agent_start handler is preview-safe and picks guidance by the
//! session surface. Unit coverage of the pure function lives in
//! `apply_guidance.rs`; this drives the real registration + dispatch.

use crate::support;
use maho_ext_api::*;
use maho_omo_config_watch::index::ConfigWatchComponent;
use std::sync::Arc;

fn api() -> ExtensionApi {
    ExtensionApi::new(
        LoadedExtension::new("omo-owner", "/fixture".into(), SourceInfo::default()),
        ExtensionSessionProfile::default(),
        EventBus::default(),
        ExtensionRuntime::default(),
    )
}

#[tokio::test]
async fn registered_handler_appends_app_guidance_without_reload() {
    let component = ConfigWatchComponent::default();
    let mut api = api();
    component.register(&mut api);
    let handlers = api
        .registered
        .handlers
        .get(&EventKind::BeforeAgentStart)
        .expect("before_agent_start handler registered");
    assert_eq!(handlers.len(), 1);
    let options = &api.registered.handler_options[&EventKind::BeforeAgentStart][0];
    assert!(options.preview_safe, "guidance hook must be preview-safe");

    let mut ctx = support::context();
    ctx.mode = ExtensionMode::Rpc;
    let mut event = ExtensionEvent::BeforeAgentStart(BeforeAgentStartEvent {
        prompt: "change the quick category model".into(),
        trigger: "prompt".into(),
        preview: false,
        images: None,
        system_prompt: "BASE".into(),
        system_prompt_options: BuildSystemPromptOptions {
            cwd: "/project".into(),
            surface: PromptSurface::App,
            ..Default::default()
        },
    });
    let result = handlers[0](&mut event, &ctx).await.expect("handler");
    match result {
        EventResult::BeforeAgentStart(answer) => {
            let prompt = answer.system_prompt.expect("system prompt");
            assert!(prompt.starts_with("BASE"));
            assert!(!prompt.contains("/reload"), "{prompt}");
            assert!(prompt.contains("`task`"), "{prompt}");
        }
        _ => panic!("expected BeforeAgentStart result"),
    }
    let _ = Arc::new(());
}

#[test]
fn guidance_surfaces_match_upstream_contract() {
    use maho_omo_config_watch::apply_guidance::append_config_apply_guidance;
    // tui offers /reload; rpc/print/json never name it (upstream test table).
    assert!(
        append_config_apply_guidance("BASE", ExtensionMode::Tui, PromptSurface::Terminal)
            .expect("tui")
            .contains("/reload")
    );
    // The app surface wins over the host mode: a Tui-mode session rendering
    // in the OmO app must never be told to run /reload (omo fa01619240).
    for mode in [
        ExtensionMode::Tui,
        ExtensionMode::Rpc,
        ExtensionMode::Print,
        ExtensionMode::Json,
    ] {
        let prompt =
            append_config_apply_guidance("BASE", mode, PromptSurface::App).expect("app guidance");
        assert!(!prompt.contains("/reload"), "{mode:?} app: {prompt}");
        assert!(prompt.contains("OmO app"), "{mode:?} app: {prompt}");
    }
    for mode in [
        ExtensionMode::Rpc,
        ExtensionMode::Print,
        ExtensionMode::Json,
    ] {
        let prompt =
            append_config_apply_guidance("BASE", mode, PromptSurface::Terminal).expect("guidance");
        assert!(!prompt.contains("/reload"), "{mode:?}: {prompt}");
    }
}
