use super::*;

// Upstream: packages/memory-core/src/sync/engine/adapters/git-sync-repo.ts.
struct SanitizingExec;

impl SanitizingExec {
    fn execute(
        &self,
        argv: &[String],
        options: &GitExecOptions,
        index: Option<&Path>,
    ) -> std::io::Result<crate::git::exec::GitExecResult> {
        if options.stdin.is_some() {
            return Err(std::io::Error::other("test executor does not accept stdin"));
        }
        let mut command = std::process::Command::new("git");
        command
            .args(["-c", "core.fsmonitor=false"])
            .args(argv)
            .current_dir(&options.cwd)
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_TERMINAL_PROMPT", "0");
        for (name, value) in &options.env {
            if !name.eq_ignore_ascii_case("GIT_INDEX_FILE") {
                command.env(name, value);
            }
        }
        if let Some(index) = index {
            command.env("GIT_INDEX_FILE", index);
        }
        let output = command.output()?;
        Ok(crate::git::exec::GitExecResult {
            code: output.status.code().unwrap_or(1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            termination: None,
        })
    }
}

impl GitExec for SanitizingExec {
    fn run(
        &self,
        argv: &[String],
        options: &GitExecOptions,
    ) -> std::io::Result<crate::git::exec::GitExecResult> {
        self.execute(argv, options, None)
    }

    fn run_with_index(
        &self,
        argv: &[String],
        options: &GitExecOptions,
        index: &Path,
    ) -> std::io::Result<crate::git::exec::GitExecResult> {
        self.execute(argv, options, Some(index))
    }
}

fn git(dir: &Path, argv: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
    let out = std::process::Command::new("git")
        .args(argv)
        .current_dir(dir)
        .env_remove("GIT_INDEX_FILE")
        .output()?;
    if !out.status.success() {
        return Err(format!("git {argv:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn init(dir: &Path) -> Result<(), Box<dyn std::error::Error>> {
    git(dir, &["init", "-q"])?;
    git(dir, &["config", "user.email", "a@b.c"])?;
    git(dir, &["config", "user.name", "A"])?;
    Ok(())
}

fn repo(dir: &Path) -> GitSyncRepo {
    create_git_sync_repo(GitSyncRepoOptions {
        root: dir.to_path_buf(),
        exec: None,
    })
}

fn sanitizing_repo(dir: &Path) -> GitSyncRepo {
    create_git_sync_repo(GitSyncRepoOptions {
        root: dir.to_path_buf(),
        exec: Some(Arc::new(SanitizingExec)),
    })
}

#[test]
fn private_index_keeps_staged_changes_when_git_environment_is_sanitized()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    init(dir.path())?;
    for name in ["a.md", "remove.md", "other.md"] {
        std::fs::write(dir.path().join(name), "original")?;
    }
    git(dir.path(), &["add", "--", "a.md", "remove.md", "other.md"])?;
    git(
        dir.path(),
        &["-c", "commit.gpgsign=false", "commit", "-qm", "seed"],
    )?;
    std::fs::write(dir.path().join("a.md"), "updated")?;
    std::fs::remove_file(dir.path().join("remove.md"))?;
    std::fs::write(dir.path().join("other.md"), "staged")?;
    git(dir.path(), &["add", "--", "other.md"])?;
    let index = dir.path().join(".git/index");
    let before = std::fs::read(&index)?;

    let tree = sanitizing_repo(dir.path()).stage_tree(&["a.md".into(), "remove.md".into()])?;

    assert_eq!(std::fs::read(index)?, before);
    assert_eq!(
        git(dir.path(), &["ls-tree", "-r", "--name-only", &tree])?,
        "a.md\nother.md"
    );
    assert_eq!(
        git(dir.path(), &["show", &format!("{tree}:a.md")])?,
        "updated"
    );
    assert_eq!(
        git(dir.path(), &["show", &format!("{tree}:other.md")])?,
        "original"
    );
    assert_eq!(git(dir.path(), &["show", ":other.md"])?, "staged");
    for entry in std::fs::read_dir(dir.path().join(".git/omo-sync"))? {
        assert!(!entry?.file_name().to_string_lossy().starts_with("index."));
    }
    Ok(())
}

#[test]
fn private_index_starts_empty_without_head_when_git_environment_is_sanitized()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    init(dir.path())?;
    std::fs::write(dir.path().join("sync.md"), "sync")?;
    std::fs::write(dir.path().join("other.md"), "staged")?;
    git(dir.path(), &["add", "--", "other.md"])?;
    let index = dir.path().join(".git/index");
    let before = std::fs::read(&index)?;

    let tree = sanitizing_repo(dir.path()).stage_tree(&["sync.md".into()])?;

    assert_eq!(std::fs::read(index)?, before);
    assert_eq!(
        git(dir.path(), &["ls-tree", "-r", "--name-only", &tree])?,
        "sync.md"
    );
    assert_eq!(git(dir.path(), &["show", ":other.md"])?, "staged");
    Ok(())
}

#[test]
fn commits_only_the_given_paths_as_omo_sync_and_finds_its_trailer()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    init(dir.path())?;
    std::fs::write(dir.path().join("a.md"), "a")?;
    std::fs::write(dir.path().join("other.md"), "dirty")?;
    let repo = repo(dir.path());
    assert_eq!(repo.head()?, None);
    assert!(!repo.has_sync_commit("1-1")?);
    repo.commit(
        &["a.md".to_string()],
        "sync: 1 memories updated\n\nSync-Seq: 1-1\nSync-Principals: x",
    )?;
    assert!(repo.has_sync_commit("1-1")?);
    assert!(!repo.has_sync_commit("2-2")?);
    assert_eq!(
        git(dir.path(), &["log", "-1", "--format=%an <%ae>"])?,
        "OmO Sync <sync@omo.invalid>"
    );
    assert_eq!(
        git(dir.path(), &["ls-tree", "-r", "--name-only", "HEAD"])?,
        "a.md"
    );
    assert!(git(dir.path(), &["status", "--porcelain"])?.contains("?? other.md"));
    Ok(())
}

#[test]
fn staging_a_never_tracked_missing_path_is_a_no_op() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    init(dir.path())?;
    std::fs::write(dir.path().join("keep.md"), "k")?;
    let repo = repo(dir.path());
    repo.commit(&["keep.md".to_string()], "seed")?;
    let tree = repo.stage_tree(&["ghost.md".to_string()])?;
    assert_eq!(tree, repo.head_tree()?);
    Ok(())
}

#[test]
fn a_missing_tracked_path_stages_as_a_delete_without_touching_the_shared_index()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    init(dir.path())?;
    std::fs::write(dir.path().join("a.md"), "a")?;
    let repo = repo(dir.path());
    repo.commit(&["a.md".to_string()], "seed")?;
    repo.sync_index(&["a.md".to_string()])?;
    std::fs::remove_file(dir.path().join("a.md"))?;
    let tree = repo.stage_tree(&["a.md".to_string()])?;
    assert_ne!(tree, repo.head_tree()?);
    assert_eq!(git(dir.path(), &["ls-files"])?, "a.md");
    Ok(())
}

#[test]
fn shared_index_is_reconciled_after_commit_or_resume() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    init(dir.path())?;
    std::fs::write(dir.path().join("a.md"), "first")?;
    std::fs::write(dir.path().join("other.md"), "first")?;
    let repo = repo(dir.path());
    repo.commit(&["a.md".into(), "other.md".into()], "seed")?;
    repo.sync_index(&["a.md".into(), "other.md".into()])?;
    std::fs::write(dir.path().join("a.md"), "synced")?;
    std::fs::write(dir.path().join("other.md"), "staged local")?;
    git(dir.path(), &["add", "other.md"])?;
    repo.commit(&["a.md".into()], "sync")?;
    repo.sync_index(&["a.md".into()])?;
    repo.sync_index(&["a.md".into()])?;
    assert_eq!(
        git(dir.path(), &["diff", "--cached", "--name-only"])?,
        "other.md"
    );
    assert_eq!(git(dir.path(), &["diff", "--name-only"])?, "");
    Ok(())
}
#[test]
fn unknown_lock_ownership_is_classified_and_kept() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    init(dir.path())?;
    std::fs::write(dir.path().join("a.md"), "a")?;
    let repo = repo(dir.path());
    repo.commit(&["a.md".into()], "seed")?;
    std::fs::write(dir.path().join(".git/index.lock"), "held")?;
    assert!(matches!(
        repo.sync_index(&["a.md".into()]),
        Err(super::super::super::error::EngineError::StrandedLock(_))
    ));
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".git/index.lock"))?,
        "held"
    );
    Ok(())
}
