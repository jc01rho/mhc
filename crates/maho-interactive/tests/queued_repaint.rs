use maho_tui::tui::Component;

#[tokio::test]
async fn queued_input_stays_shown_as_queued_after_a_history_repaint() {
    // senpi#6425: a repaint must not make queued input look delivered or lost.
    let (mut mode, _directory, session) =
        super::runtime35_native::native_mode_with_session_and_provider_retaining_session(
            None,
            |cwd| maho_core::session_manager::SessionManager::in_memory(cwd, None, None),
            "faux",
            "faux-1",
            false,
        );
    session
        .follow_up(
            "queued second",
            None,
            maho_core::agent_session::QueuedInputOptions::default(),
        )
        .await
        .expect("queue follow-up");
    let before = mode.render(80).join("\n");
    assert!(
        before.contains("queued second"),
        "pending region shows the queue"
    );
    mode.rebuild_history();
    let after = mode.render(80).join("\n");
    assert!(
        after.contains("queued second"),
        "queued input stays visible after repaint"
    );
    let delivered: Vec<String> = session
        .messages()
        .into_iter()
        .filter(|message| message.role() == "user")
        .map(|message| format!("{message:?}"))
        .collect();
    assert!(
        delivered.iter().all(|text| !text.contains("queued second")),
        "queued input is not a delivered user message"
    );
}
