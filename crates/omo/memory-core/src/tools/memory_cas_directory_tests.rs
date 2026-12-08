// Source: packages/memory-core/src/tools/memory.ts and observed-versions.ts.
use std::fs;

use crate::tools::memory::{MemoryToolParams, run_memory_tool, run_memory_tool_with_observations};
use crate::tools::memory_apply_patch_test_support::{create_patch_fixture, test_author};
use crate::tools::memory_cas_tests::observe;
use crate::tools::tool_errors::MemoryToolErrorKind;

#[test]
fn unobserved_file_retains_the_existing_write_behavior() {
    let note = "---\ndescription: Seed\n---\noriginal";
    let (_temp, repo) = create_patch_fixture(&[("one.md", note), ("two.md", note)]);
    let observations = observe(&[&repo.dir.join("one.md")]);

    let result = run_memory_tool_with_observations(
        &repo,
        &test_author(),
        &MemoryToolParams {
            command: Some("str_replace".into()),
            reason: "unobserved edit".into(),
            file_path: Some("two.md".into()),
            old_string: Some("original".into()),
            new_string: Some("changed".into()),
            ..Default::default()
        },
        None,
        &observations,
    )
    .expect("unobserved write");

    assert!(result.commit.is_some());
    assert!(
        fs::read_to_string(repo.dir.join("two.md"))
            .expect("read")
            .contains("changed")
    );
    assert_eq!(
        fs::read_to_string(repo.dir.join("one.md")).expect("read"),
        note
    );
}

#[test]
fn directory_delete_refuses_an_observed_file_moved_after_the_read() {
    let note = "---\ndescription: Seed\n---\noriginal";
    let (_temp, repo) =
        create_patch_fixture(&[("reference/one.md", note), ("reference/two.md", note)]);
    let one = repo.dir.join("reference/one.md");
    let observations = observe(&[&one]);
    run_memory_tool(
        &repo,
        &test_author(),
        &MemoryToolParams {
            command: Some("rename".into()),
            reason: "move observed file".into(),
            old_path: Some("reference/one.md".into()),
            new_path: Some("moved.md".into()),
            ..Default::default()
        },
        None,
    )
    .expect("move");
    let head = repo.head().expect("head");

    let error = run_memory_tool_with_observations(
        &repo,
        &test_author(),
        &MemoryToolParams {
            command: Some("delete".into()),
            reason: "delete directory".into(),
            file_path: Some("reference".into()),
            ..Default::default()
        },
        None,
        &observations,
    )
    .expect_err("missing observed file");

    assert!(matches!(
        error.kind,
        MemoryToolErrorKind::StaleRead {
            file_path,
            actual: None,
            ..
        } if file_path == one
    ));
    assert_eq!(repo.head().expect("head"), head);
    assert!(repo.dir.join("reference/two.md").exists());
    assert!(repo.dir.join("moved.md").exists());
}

#[cfg(unix)]
#[test]
fn directory_delete_refuses_a_retargeted_observed_symlink_with_identical_contents() {
    use std::os::unix::fs::symlink;

    let note = "---\ndescription: Seed\n---\noriginal";
    let (_temp, repo) =
        create_patch_fixture(&[("reference/one.md", note), ("reference/two.md", note)]);
    let alias = repo.dir.join("reference/alias.md");
    symlink("one.md", &alias).expect("create alias");
    repo.commit_write(&["reference/alias.md"], "create alias", &test_author())
        .expect("commit alias");
    let mut observations = observe(&[&alias]);
    observations.aliases.insert(
        alias.clone(),
        alias.canonicalize().expect("canonical alias"),
    );
    fs::remove_file(&alias).expect("remove alias");
    symlink("two.md", &alias).expect("retarget alias");
    repo.commit_write(&["reference/alias.md"], "retarget alias", &test_author())
        .expect("commit retarget");
    let head = repo.head().expect("head");

    let error = run_memory_tool_with_observations(
        &repo,
        &test_author(),
        &MemoryToolParams {
            command: Some("delete".into()),
            reason: "delete directory".into(),
            file_path: Some("reference".into()),
            ..Default::default()
        },
        None,
        &observations,
    )
    .expect_err("retargeted observed alias");

    assert!(matches!(
        error.kind,
        MemoryToolErrorKind::StaleRead {
            file_path,
            actual: None,
            ..
        } if file_path == alias
    ));
    assert_eq!(repo.head().expect("head"), head);
    assert!(repo.dir.join("reference/one.md").exists());
    assert!(repo.dir.join("reference/two.md").exists());
}
