// Source: packages/memory-core/src/tools/memory-cas.test.ts and memory.ts.
use std::cell::RefCell;
use std::fs;
use std::path::Path;

use crate::git::GitMemoryRepo;
use crate::tools::memory::{
    MemoryToolLock, MemoryToolParams, MemoryToolResult, run_memory_tool,
    run_memory_tool_with_observations,
};
use crate::tools::memory_apply_patch::run_memory_apply_patch_with_observations;
use crate::tools::memory_apply_patch_test_support::{
    create_patch_fixture, test_author, test_params,
};
use crate::tools::observed_versions::{MemoryReadObservations, memory_content_version};
use crate::tools::tool_errors::{MemoryToolError, MemoryToolErrorKind};

pub(super) fn observe(paths: &[&Path]) -> MemoryReadObservations {
    let mut observations = MemoryReadObservations::default();
    for path in paths {
        observations.versions.insert(
            path.to_path_buf(),
            memory_content_version(&fs::read(path).expect("read observed file")),
        );
    }
    observations
}

struct PriorWrite<'a> {
    repo: &'a GitMemoryRepo,
    head: RefCell<Option<String>>,
}

impl MemoryToolLock for PriorWrite<'_> {
    fn with_lock(
        &self,
        _domain: &str,
        operation: &mut dyn FnMut() -> Result<MemoryToolResult, MemoryToolError>,
    ) -> Result<MemoryToolResult, MemoryToolError> {
        run_memory_tool(
            self.repo,
            &test_author(),
            &MemoryToolParams {
                command: Some("insert".into()),
                reason: "winner".into(),
                file_path: Some("two.md".into()),
                insert_line: Some(1),
                insert_text: Some("concurrent".into()),
                ..Default::default()
            },
            None,
        )?;
        *self.head.borrow_mut() = self
            .repo
            .head()
            .map_err(|error| MemoryToolError::new(error.to_string()))?;
        operation()
    }
}

#[test]
fn stale_reads_are_checked_inside_the_lock_before_any_target_changes() {
    for command in ["apply_patch", "memory_apply_patch", "str_replace"] {
        let note = "---\ndescription: Seed\n---\noriginal";
        let (_temp, repo) = create_patch_fixture(&[("one.md", note), ("two.md", note)]);
        let one = repo.dir.join("one.md");
        let two = repo.dir.join("two.md");
        let observations = observe(&[&one, &two]);
        let lock = PriorWrite {
            repo: &repo,
            head: RefCell::new(None),
        };
        let patch = "*** Begin Patch\n*** Update File: one.md\n@@\n-original\n+patched\n*** Update File: two.md\n@@\n-original\n+patched\n*** End Patch";
        let error = if command == "memory_apply_patch" {
            run_memory_apply_patch_with_observations(
                &repo,
                &test_params("patch", patch),
                Some(&lock),
                &observations,
            )
            .expect_err("stale patch")
        } else {
            run_memory_tool_with_observations(
                &repo,
                &test_author(),
                &MemoryToolParams {
                    command: Some(command.into()),
                    reason: "edit".into(),
                    file_path: Some("two.md".into()),
                    old_string: Some("original".into()),
                    new_string: Some("patched".into()),
                    input: Some(patch.into()),
                    ..Default::default()
                },
                Some(&lock),
                &observations,
            )
            .expect_err("stale edit")
        };
        match &error.kind {
            MemoryToolErrorKind::StaleRead {
                file_path,
                expected,
                actual,
            } => {
                assert_eq!(file_path, &two, "{command}");
                assert_eq!(Some(expected), observations.versions.get(&two), "{command}");
                let current = memory_content_version(&fs::read(&two).expect("current bytes"));
                assert_eq!(actual.as_deref(), Some(current.as_str()), "{command}");
            }
            other => panic!("expected stale read for {command}, got {other:?}"),
        }
        assert_eq!(
            repo.head().expect("head"),
            lock.head.borrow().clone(),
            "{command}"
        );
        assert_eq!(repo.status(&[] as &[&str]).expect("status").trim(), "");
        assert_eq!(fs::read_to_string(&one).expect("one"), note);
        assert!(
            fs::read_to_string(&two)
                .expect("two")
                .contains("concurrent")
        );
    }
}

#[test]
fn duplicate_multiline_insert_succeeds_even_when_the_observation_is_stale() {
    let note = "---\ndescription: Seed\n---\nalpha\nbeta\ngamma";
    let (_temp, repo) = create_patch_fixture(&[("two.md", note)]);
    let path = repo.dir.join("two.md");
    let observations = observe(&[&path]);
    run_memory_tool(
        &repo,
        &test_author(),
        &MemoryToolParams {
            command: Some("insert".into()),
            reason: "concurrent update".into(),
            file_path: Some("two.md".into()),
            insert_line: Some(1),
            insert_text: Some("new".into()),
            ..Default::default()
        },
        None,
    )
    .expect("concurrent write");
    let head = repo.head().expect("head");
    let before = fs::read(&path).expect("read");

    let result = run_memory_tool_with_observations(
        &repo,
        &test_author(),
        &MemoryToolParams {
            command: Some("insert".into()),
            reason: "repeat".into(),
            file_path: Some("two.md".into()),
            insert_line: Some(1),
            insert_text: Some("beta\ngamma".into()),
            ..Default::default()
        },
        None,
        &observations,
    )
    .expect("duplicate insert");

    assert!(result.commit.is_none());
    assert_eq!(repo.head().expect("head"), head);
    assert_eq!(fs::read(&path).expect("read"), before);
    assert_eq!(repo.status(&[] as &[&str]).expect("status").trim(), "");
}

#[test]
fn each_edit_refuses_a_changed_observed_file() {
    for command in [
        "str_replace",
        "insert",
        "delete",
        "rename",
        "update_description",
    ] {
        let note = "---\ndescription: Seed\n---\noriginal";
        let (_temp, repo) = create_patch_fixture(&[("note.md", note)]);
        let path = repo.dir.join("note.md");
        let observations = observe(&[&path]);
        run_memory_tool(
            &repo,
            &test_author(),
            &MemoryToolParams {
                command: Some("str_replace".into()),
                reason: "concurrent update".into(),
                file_path: Some("note.md".into()),
                old_string: Some("original".into()),
                new_string: Some("changed".into()),
                ..Default::default()
            },
            None,
        )
        .expect("concurrent write");
        let head = repo.head().expect("head");
        let before = fs::read(&path).expect("read");

        let error = run_memory_tool_with_observations(
            &repo,
            &test_author(),
            &MemoryToolParams {
                command: Some(command.into()),
                reason: "stale edit".into(),
                file_path: Some("note.md".into()),
                old_path: Some("note.md".into()),
                new_path: Some("moved.md".into()),
                old_string: Some("original".into()),
                new_string: Some("replacement".into()),
                insert_line: Some(1),
                insert_text: Some("not yet present".into()),
                description: Some("New description".into()),
                ..Default::default()
            },
            None,
            &observations,
        )
        .expect_err("stale edit");

        assert!(
            matches!(error.kind, MemoryToolErrorKind::StaleRead { .. }),
            "{command}"
        );
        assert_eq!(repo.head().expect("head"), head, "{command}");
        assert_eq!(fs::read(&path).expect("read"), before, "{command}");
        assert!(!repo.dir.join("moved.md").exists(), "{command}");
        assert_eq!(repo.status(&[] as &[&str]).expect("status").trim(), "");
    }
}
