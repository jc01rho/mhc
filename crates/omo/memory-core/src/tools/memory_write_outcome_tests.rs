// Source: packages/memory-core/src/tools/memory-validation.test.ts and memory-stale-hook.test.ts.
use crate::tools::memory::{MemoryToolParams, MemoryWriter, run_memory_tool_as};
use crate::tools::memory_apply_patch_test_support::{create_patch_fixture, test_author};

#[test]
fn human_command_still_refuses_a_byte_identical_edit() {
    let note = "---\ndescription: Seed\n---\noriginal";
    let (_temp, repo) = create_patch_fixture(&[("note.md", note)]);
    let head = repo.head().expect("head");
    let params = MemoryToolParams {
        command: Some("str_replace".into()),
        reason: "unchanged".into(),
        file_path: Some("note.md".into()),
        old_string: Some("original".into()),
        new_string: Some("original".into()),
        ..Default::default()
    };

    let result = run_memory_tool_as(
        &repo,
        &test_author(),
        &params,
        None,
        MemoryWriter::HumanCommand,
    );

    assert!(result.is_err());
    assert_eq!(repo.head().expect("head"), head);
    assert_eq!(repo.status(&[] as &[&str]).expect("status").trim(), "");
}

#[cfg(unix)]
#[test]
fn foreign_hook_refusal_restores_the_write_and_allows_a_later_unrelated_write() {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    use crate::tools::claim_frontmatter::ClaimReceipt;
    use crate::tools::memory::{MemoryToolProvenanceInput, run_memory_tool};
    use crate::tools::tool_errors::MemoryToolErrorKind;

    let note = "---\ndescription: Seed\n---\noriginal";
    let (_temp, repo) = create_patch_fixture(&[("note.md", note)]);
    let hooks = repo.dir.join(".git/hooks");
    fs::create_dir_all(&hooks).expect("hooks directory");
    let hook = hooks.join("pre-commit");
    let script = "#!/bin/sh\ncase \"$(git diff --cached)\" in *\"provenance:\"*) echo HOOK_REFUSAL_TEST_TOKEN >&2; exit 1;; esac\nexit 0\n";
    fs::write(&hook, script).expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("enable hook");
    let head = repo.head().expect("head");

    let error = run_memory_tool(
        &repo,
        &test_author(),
        &MemoryToolParams {
            command: Some("str_replace".into()),
            reason: "claimed edit".into(),
            file_path: Some("note.md".into()),
            old_string: Some("original".into()),
            new_string: Some("changed".into()),
            provenance: Some(MemoryToolProvenanceInput {
                session_id: "session".into(),
                user_turns: 1,
                claim: Some(ClaimReceipt::Agent { downgraded: true }),
            }),
            ..Default::default()
        },
        None,
    )
    .expect_err("foreign hook must reject the claim");

    assert_eq!(error.kind, MemoryToolErrorKind::CommitHookRefused);
    assert!(error.message.contains("HOOK_REFUSAL_TEST_TOKEN"));
    assert_eq!(repo.head().expect("head"), head);
    assert_eq!(
        fs::read_to_string(repo.dir.join("note.md")).expect("note"),
        note
    );
    assert_eq!(repo.status(&[] as &[&str]).expect("status").trim(), "");

    let next = run_memory_tool(
        &repo,
        &test_author(),
        &MemoryToolParams {
            command: Some("create".into()),
            reason: "unrelated write".into(),
            file_path: Some("other.md".into()),
            description: Some("Other".into()),
            file_text: Some("unrelated".into()),
            ..Default::default()
        },
        None,
    )
    .expect("next write");
    assert!(next.commit.is_some());
    assert_eq!(fs::read_to_string(hook).expect("hook"), script);
    assert_eq!(repo.status(&[] as &[&str]).expect("status").trim(), "");
}
