//! MEDIUM 2/4 (merge-gate PR #260): the kernel shell entry reaches a live cell, and the
//! process-mode entry acquires `Worker` through the CJS object (senpi#4527).
use maho_ai::utils::abort::AbortController;
use maho_codemode::{
    bridge::protocol::{BridgeConnectionConfig, KernelMemoryThresholds},
    config::feature_settings::JsIsolation,
    kernels::{
        js::context_manager::{JavaScriptKernel, JavaScriptKernelStart},
        shared::subprocess_contract::KernelRunInput,
    },
};
use serde_json::{Value, json};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};

fn connection() -> BridgeConnectionConfig {
    BridgeConnectionConfig {
        port: 1,
        token: "kernel-shell-env-test".into(),
        local_roots: None,
        artifacts_dir: None,
        parallel_pool_width: Some(2),
    }
}

async fn start_process_kernel(session_env: Option<HashMap<String, String>>) -> JavaScriptKernel {
    tokio::time::timeout(
        Duration::from_secs(15),
        JavaScriptKernel::start_with_memory(
            Path::new(env!("CARGO_MANIFEST_DIR")),
            "kernel-shell-env",
            JavaScriptKernelStart {
                isolation: JsIsolation::Process,
                parallel_pool_width: 2,
                session_env,
                connection: connection(),
                names: Arc::new(|| Ok((vec![], vec![]))),
                shutdown: AbortController::new(),
                memory: KernelMemoryThresholds {
                    gc_watermark_bytes: u64::MAX,
                    notice_bytes: u64::MAX,
                    ceiling_bytes: u64::MAX,
                },
                env_passthrough: None,
            },
        ),
    )
    .await
    .expect("bounded start")
    .expect("process kernel")
}

async fn cell(kernel: &JavaScriptKernel, id: &str, code: &str) -> Value {
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        kernel.run(
            KernelRunInput {
                cell_id: id.into(),
                code: code.into(),
                timeout_ms: Some(10_000),
            },
            |_| {},
        ),
    )
    .await
    .expect("bounded cell")
    .expect("result");
    assert_eq!(result["ok"], true, "{result}");
    serde_json::from_str(result["valueRepr"].as_str().expect("valueRepr")).expect("cell json")
}

/// The shell entry computed at session start (trusted project) must be visible inside a
/// cell, and an inherited stale value must be replaced, not leaked.
#[tokio::test]
async fn session_env_reaches_the_cell_and_replaces_an_inherited_kernel_bash() {
    let root = tempfile::tempdir().expect("tempdir");
    let agent = root.path().join("agent");
    let project = root.path().join("project");
    std::fs::create_dir_all(&agent).expect("agent dir");
    std::fs::create_dir_all(project.join(".omo")).expect("project config dir");
    std::fs::write(
        agent.join("settings.json"),
        r#"{"shellPath":"C:\\global\\bash.exe"}"#,
    )
    .expect("agent settings");
    std::fs::write(
        project.join(".omo").join("settings.json"),
        r#"{"shellPath":"C:\\project\\bash.exe"}"#,
    )
    .expect("project settings");

    // Trusted: the project's shellPath wins, exactly as session_shell_path resolves it.
    let trusted = maho_codemode::kernels::kernel_path_env::session_shell_path(
        &project,
        &agent,
        root.path(),
        true,
    );
    assert_eq!(trusted.as_deref(), Some(r"C:\project\bash.exe"));

    // Feed the resolved entry the way session start does, then read it back in a cell.
    let mut session_env: HashMap<String, String> = HashMap::new();
    session_env.insert(
        maho_codemode::kernels::kernel_path_env::KERNEL_BASH_ENV.into(),
        trusted.expect("trusted shellPath"),
    );
    session_env.insert("Path".into(), r"C:\Windows\System32".to_owned());
    let kernel = start_process_kernel(Some(session_env)).await;
    let seen = cell(
        &kernel,
        "kernel-bash",
        "process.env.SENPI_KERNEL_BASH ?? null",
    )
    .await;
    kernel.close().await.expect("close");
    assert_eq!(seen, json!(r"C:\project\bash.exe"));
}

/// Untrusted: the project setting is ignored and the agent-dir setting applies.
#[tokio::test]
async fn untrusted_project_shell_path_is_ignored_in_session_env_resolution() {
    let root = tempfile::tempdir().expect("tempdir");
    let agent = root.path().join("agent");
    let project = root.path().join("project");
    std::fs::create_dir_all(&agent).expect("agent dir");
    std::fs::create_dir_all(project.join(".omo")).expect("project config dir");
    std::fs::write(
        agent.join("settings.json"),
        r#"{"shellPath":"C:\\global\\bash.exe"}"#,
    )
    .expect("agent settings");
    std::fs::write(
        project.join(".omo").join("settings.json"),
        r#"{"shellPath":"C:\\project\\bash.exe"}"#,
    )
    .expect("project settings");
    let resolved = maho_codemode::kernels::kernel_path_env::session_shell_path(
        &project,
        &agent,
        root.path(),
        false,
    );
    assert_eq!(resolved.as_deref(), Some(r"C:\global\bash.exe"));
}

/// senpi#4527: under Bun, the process entry must not fix the worker_threads ESM
/// namespace before cell ownership patches it. A cell's import() must see the same
/// exports object identity as process.getBuiltinModule (the CJS object).
#[tokio::test]
async fn process_entry_worker_comes_from_the_cjs_object() {
    let kernel = start_process_kernel(None).await;
    let differ = cell(
        &kernel,
        "builtin-namespace",
        "const differ=[]; for (const [name,keys] of Object.entries({'node:worker_threads':['Worker','isMainThread','parentPort']})) { const ns=await import(name); const live=process.getBuiltinModule(name); for (const k of keys) if (ns[k]!==live[k]) differ.push(name+'.'+k); } JSON.stringify(differ)",
    )
    .await;
    kernel.close().await.expect("close");
    assert_eq!(differ, json!("[]"));
}
