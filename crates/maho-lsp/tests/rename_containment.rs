//! `lsp_rename` against `tests/fixtures/fake_lsp.py` (requires Python 3 on `PATH`; fails without it):
//! a server-supplied edit that reaches outside the workspace is refused as a whole.
use maho_lsp::client::ClientTimings;
use maho_lsp::config::ConfigPaths;
use maho_lsp::tools::LspTools;
use maho_lsp::{LspManager, LspManagerOptions};
use std::path::{Path, PathBuf};

// Windows names the interpreter `python.exe`, or `python3.exe` via the launcher.
#[cfg(windows)]
const PYTHON_NAMES: &[&str] = &["python3.exe", "python.exe"];
#[cfg(not(windows))]
const PYTHON_NAMES: &[&str] = &["python3"];

fn python() -> PathBuf {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .flat_map(|dir| PYTHON_NAMES.iter().map(move |name| dir.join(name)))
        .find(|candidate| candidate.is_file())
        .expect("a Python 3 interpreter must be on PATH to run the fake language server")
}

fn fixture() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/fake_lsp.py")
        .display()
        .to_string()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rename_edit_reaching_outside_the_workspace_changes_nothing() {
    let python = python();
    let dir = tempfile::tempdir().expect("workspace");
    let outside = tempfile::tempdir().expect("outside");
    let cwd = dir.path();
    std::fs::write(cwd.join(".git"), "").expect("marker");
    let config = cwd.join("lsp-client.json");
    let entry = serde_json::json!({"lsp": {"fake": {"command": [python.display().to_string(), fixture()], "extensions": [".zig"], "initTimeoutMs": 20000}}});
    std::fs::write(&config, entry.to_string()).expect("config");
    let tools = LspTools::new(
        LspManager::new(LspManagerOptions {
            timings: ClientTimings::immediate(),
            ..LspManagerOptions::default()
        }),
        // A project file cannot name a server command, so the fake server is a user-level entry.
        ConfigPaths {
            project: vec![],
            user: vec![config],
        },
    );
    let source = cwd.join("a.zig");
    std::fs::write(&source, "let foo = 1;\n").expect("source");
    let victim = outside.path().join("victim.txt");
    std::fs::write(&victim, "safe").expect("victim");
    // Python's `Path.as_uri()` cannot use the `\\?\` path Windows `canonicalize` returns.
    #[cfg(not(windows))]
    let victim = victim.canonicalize().expect("canonical victim");

    let output = tools
        .rename(cwd, "a.zig", 1, 5, &format!("escape:{}", victim.display()))
        .await
        .expect("rename result");
    assert!(
        output.text.contains("outside the authorized workspace"),
        "{}",
        output.text
    );
    assert_eq!(output.details["apply"]["success"], false);
    assert_eq!(
        output.details["apply"]["filesModified"],
        serde_json::json!([])
    );
    assert_eq!(std::fs::read_to_string(&victim).expect("victim"), "safe");
    assert_eq!(
        std::fs::read_to_string(&source).expect("source"),
        "let foo = 1;\n",
        "the in-workspace half of a rejected edit must not be applied either"
    );

    let output = tools
        .rename(cwd, "a.zig", 1, 5, "bar")
        .await
        .expect("rename result");
    assert_eq!(output.details["apply"]["success"], true, "{}", output.text);
    assert_eq!(
        std::fs::read_to_string(&source).expect("source"),
        "let bar = 1;\n"
    );
    tools.manager.stop_all().await;
}
