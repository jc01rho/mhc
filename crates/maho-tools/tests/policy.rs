use maho_tools::{definition::*, filesystem_policy::*, grep::*, ls::*, write::*};
use serde_json::json;
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[tokio::test]
async fn write_denial_preserves_reason_and_has_no_side_effects() {
    let temp = tempfile::tempdir().unwrap();
    let allowed = temp.path().join("allowed");
    let checker: FilesystemPolicyChecker = Arc::new(move |request| {
        let allow = request.canonical_path.starts_with(&allowed);
        Box::pin(async move {
            Ok(if allow {
                FilesystemPolicyDecision::Allow
            } else {
                FilesystemPolicyDecision::Deny {
                    reason: "Write outside filesystem-policy roots is refused".into(),
                }
            })
        })
    });
    let tool = create_write_tool_definition(
        temp.path().into(),
        WriteToolOptions {
            filesystem_policy: Some(checker),
            ..Default::default()
        },
    );
    let error = (tool.execute)(ToolCall {
        id: "policy-qa",
        params: json!({"path":"outside/new.txt","content":"not written"}),
        signal: AbortSignal::default(),
        on_update: None,
        context: None,
    })
    .await
    .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Write outside filesystem-policy roots is refused"
    );
    assert!(!temp.path().join("outside").exists());
    println!("{error}");
}

#[tokio::test]
async fn write_does_not_read_or_reveal_baseline_when_read_is_denied() {
    let temp = tempfile::tempdir().expect("tempdir");
    let path = temp.path().join("secret.txt");
    std::fs::write(&path, "previous secret\n").expect("baseline");
    let checker: FilesystemPolicyChecker = Arc::new(|request| {
        Box::pin(async move {
            Ok(match request.operation {
                FilesystemOperation::Read => FilesystemPolicyDecision::Deny {
                    reason: "read denied".into(),
                },
                FilesystemOperation::Write | FilesystemOperation::Enumerate => {
                    FilesystemPolicyDecision::Allow
                }
            })
        })
    });
    let tool = create_write_tool_definition(
        temp.path().into(),
        WriteToolOptions {
            filesystem_policy: Some(checker),
            ..Default::default()
        },
    );
    let result = (tool.execute)(ToolCall {
        id: "write-without-read",
        params: json!({"path": "secret.txt", "content": "replacement\n"}),
        signal: AbortSignal::default(),
        on_update: None,
        context: None,
    })
    .await
    .expect("write is allowed");
    assert_eq!(
        std::fs::read_to_string(path).expect("written"),
        "replacement\n"
    );
    assert!(result.details.is_none());
    assert!(!format!("{:?}", result.content).contains("previous secret"));
}

#[tokio::test]
async fn first_denial_short_circuits_later_policies() {
    let deny = FilesystemPolicy {
        check: Arc::new(|_| {
            Box::pin(async {
                Ok(FilesystemPolicyDecision::Deny {
                    reason: "first".into(),
                })
            })
        }),
        denied_roots: None,
        prunes_below: None,
        excludes_entry: None,
    };
    let later = FilesystemPolicy {
        check: Arc::new(|_| panic!("later policy ran after denial")),
        denied_roots: None,
        prunes_below: None,
        excludes_entry: None,
    };
    let checker = compose_filesystem_policies(vec![deny, later]).unwrap();
    assert_eq!(
        checker(FilesystemPolicyRequest {
            operation: FilesystemOperation::Write,
            canonical_path: "/x".into(),
            tool_name: "write".into()
        })
        .await
        .unwrap(),
        FilesystemPolicyDecision::Deny {
            reason: "first".into()
        }
    );
}

#[cfg(unix)]
#[tokio::test]
async fn canonicalizes_missing_descendants_through_symlink() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::create_dir(root.join("real")).unwrap();
    std::os::unix::fs::symlink(root.join("real"), root.join("alias")).unwrap();
    assert_eq!(
        canonicalize_filesystem_path(&root.join("alias/new/file"))
            .await
            .unwrap(),
        root.join("real/new/file")
    );
}

/// A policy that leaves out every walked entry named `vault` (senpi#7687), and prunes below `prunes`.
fn vault_policy(prunes: bool) -> FilesystemPolicy {
    let prunes_below: WalkPruneCheck = Arc::new(move |_root: &Path, _tool: &str| prunes);
    let excludes_entry: WalkEntryCheck =
        Arc::new(|entry: &Path, _tool: &str| entry.file_name().is_some_and(|name| name == "vault"));
    FilesystemPolicy {
        check: Arc::new(|_| Box::pin(async { Ok(FilesystemPolicyDecision::Allow) })),
        denied_roots: None,
        prunes_below: Some(prunes_below),
        excludes_entry: Some(excludes_entry),
    }
}
fn walk_source(policy: FilesystemPolicy) -> FilesystemWalkPolicy {
    Arc::new(move |roots: Vec<PathBuf>, tool: String| {
        let policies = vec![policy.clone()];
        Box::pin(async move { Ok(compose_walk_entry_filter(&policies, &roots, &tool)) })
    })
}
fn vault_tree() -> tempfile::TempDir {
    let temp = tempfile::tempdir().expect("tree");
    std::fs::create_dir_all(temp.path().join("vault/inner")).expect("vault");
    std::fs::write(temp.path().join("vault/inner/secret.txt"), "needle\n").expect("secret");
    std::fs::write(temp.path().join("plain.txt"), "needle\n").expect("plain");
    temp
}
fn call(params: serde_json::Value) -> ToolCall<'static> {
    ToolCall {
        id: "walk-policy",
        params,
        signal: AbortSignal::default(),
        on_update: None,
        context: None,
    }
}

#[test]
fn an_excluded_directory_prunes_everything_below_it() {
    let roots = vec![PathBuf::from("/root")];
    let walk = compose_walk_entry_filter(&[vault_policy(true)], &roots, "find").expect("filter");
    assert!(walk.excludes_below(
        Path::new("/root"),
        Path::new("/root/vault/inner/secret.txt")
    ));
    assert!(walk.excludes_below(Path::new("/root"), Path::new("/root/vault")));
    assert!(!walk.excludes_below(Path::new("/root"), Path::new("/root/plain.txt")));
    // The root was judged by the direct check, so a walk rooted inside the directory is not pruned.
    assert!(!walk.excludes_below(Path::new("/root/vault"), Path::new("/root/vault/inner")));
}

#[test]
fn a_policy_that_does_not_prune_below_the_root_leaves_the_walk_unfiltered() {
    let roots = vec![PathBuf::from("/root")];
    assert!(compose_walk_entry_filter(&[vault_policy(false)], &roots, "grep").is_none());
    assert!(compose_walk_entry_filter(&[], &roots, "grep").is_none());
}

#[tokio::test]
async fn ls_leaves_out_walked_entries_a_policy_excludes() {
    let temp = vault_tree();
    let tool = create_ls_tool_definition(
        temp.path().into(),
        LsToolOptions {
            walk_policy: Some(walk_source(vault_policy(true))),
            ..Default::default()
        },
    );
    let result = (tool.execute)(call(json!({}))).await.expect("ls");
    let listed: Vec<String> = result
        .content
        .iter()
        .filter_map(|content| match content {
            ToolContent::Text { text, .. } => Some(text.lines().map(str::to_owned)),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(listed, vec!["plain.txt".to_owned()]);
}

#[tokio::test]
async fn grep_rooted_above_an_excluded_directory_returns_nothing_from_it() {
    let temp = vault_tree();
    let tool = create_grep_tool_definition(
        temp.path().into(),
        GrepToolOptions {
            walk_policy: Some(walk_source(vault_policy(true))),
            ..Default::default()
        },
    );
    for mode in ["content", "files", "count"] {
        let result = (tool.execute)(call(json!({"pattern": "needle", "mode": mode})))
            .await
            .expect("grep");
        let details = result.details.expect("details");
        let files: Vec<&str> = details["fileMatches"]
            .as_array()
            .expect("file matches")
            .iter()
            .filter_map(|file| file["path"].as_str())
            .collect();
        assert_eq!(files, vec!["plain.txt"], "{mode}");
        assert!(!details.to_string().contains("secret.txt"), "{mode}");
    }
}
