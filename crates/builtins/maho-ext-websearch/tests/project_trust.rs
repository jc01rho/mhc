//! senpi `websearch-project-trust.test.ts` (`8e1723e7af`): a search that would use the project's websearch.json reads
//! the project trust fresh first, so a "Do not trust" saved by another process after the config was loaded sends that
//! very search to the user's own config, and a trust store that cannot be read sends nothing.

use crate::public_and_paged_search::Fake;
use maho_ai::providers::faux::{FauxAssistantMessageOptions, faux_assistant_message};
use maho_test_support::{
    faux::FauxScript,
    faux_session::{FauxSession, NativeSession},
};
use serde_json::json;
use std::{path::Path, time::Duration};

const HIT: &str = r#"{"results":[{"title":"Hit","url":"https://example.com/hit","content":"x"}]}"#;

fn write_search_config(dir: &Path, base_url: &str) {
    std::fs::create_dir_all(dir).expect("config dir");
    std::fs::write(
        dir.join("websearch.json"),
        json!({"auto": false, "providers": [{"provider": "searxng", "baseUrl": base_url}]})
            .to_string(),
    )
    .expect("websearch.json");
}

/// A trusted session whose last turn loaded the project's websearch.json (served at `/project`) under that trust,
/// beside the user's own config (served at `/user`).
async fn session_on_the_projects_config(fake: &Fake, home: &Path) -> NativeSession {
    write_search_config(home, &fake.endpoint("/user"));
    let session = FauxSession::new(FauxScript {
        name: "websearch-project-trust".into(),
        prompt: "search".into(),
        responses: vec![],
    })
    .with_project_trusted(true)
    .with_native_extension(maho_ext_host::loader::NativeExtensionFactory {
        path: "builtin:websearch".into(),
        source_info: Default::default(),
        extension: Box::new(maho_ext_websearch::WebsearchExtension {
            home: home.into(),
            provider_native_bypass: std::sync::Arc::new(|_| false),
        }),
    })
    .with_native_responses(vec![faux_assistant_message(
        "loaded",
        FauxAssistantMessageOptions::default(),
    )])
    .run_native_handle()
    .await
    .expect("session");
    write_search_config(&session.cwd().join(".senpi"), &fake.endpoint("/project"));
    tokio::time::timeout(Duration::from_secs(10), session.prompt("load".into()))
        .await
        .expect("turn timeout")
        .expect("turn task")
        .expect("turn");
    session
}

#[tokio::test]
async fn the_next_search_once_the_trust_is_withdrawn_runs_on_the_users_own_config() {
    let cases: [(&str, fn(&NativeSession), &str, bool); 3] = [
        ("the trust kept", |_| {}, "/project/search", true),
        (
            "a Do not trust saved by another process",
            |session| {
                // The session's agent dir is its cwd: this writes its trust store the way another process would.
                let folder = session.cwd().to_string_lossy().into_owned();
                maho_core::trust_manager::ProjectTrustStore::new(&folder)
                    .set(&folder, Some(false))
                    .expect("save Do not trust");
            },
            "/user/search",
            false,
        ),
        (
            "the session's own decision",
            |session| {
                session
                    .agent_session()
                    .with_settings_manager_mut(|settings| settings.set_project_trusted(false));
            },
            "/user/search",
            false,
        ),
    ];
    for (how, withdraw, served_at, trusted_after) in cases {
        let fake = Fake::start(|_| Some((200, HIT.to_owned()))).await;
        let home = tempfile::tempdir().expect("home");
        let session = session_on_the_projects_config(&fake, home.path()).await;
        withdraw(&session);
        session
            .execute_tool("web_search", json!({"query": "release notes"}))
            .await
            .expect("search");
        let trusted = session
            .agent_session()
            .with_settings_manager(|settings| settings.is_project_trusted());
        assert_eq!(
            (fake.paths(), trusted),
            (vec![served_at.to_owned()], trusted_after),
            "{how}"
        );
        session.close().await;
    }
}

#[tokio::test]
async fn a_search_while_the_trust_store_cannot_be_read_sends_nothing() {
    let fake = Fake::start(|_| Some((200, HIT.to_owned()))).await;
    let home = tempfile::tempdir().expect("home");
    let session = session_on_the_projects_config(&fake, home.path()).await;
    std::fs::write(session.cwd().join("trust.json"), "{torn").expect("tear the trust store");

    let result = session
        .execute_tool("web_search", json!({"query": "release notes"}))
        .await;
    assert!(
        !matches!(&result, Ok(result) if result.is_error != Some(true)),
        "a search whose fresh trust read failed is refused"
    );
    assert_eq!(fake.paths(), Vec::<String>::new());
    session.close().await;
}
