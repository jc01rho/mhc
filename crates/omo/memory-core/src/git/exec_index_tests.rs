//! Index regression coverage for `git/exec-environment.test.ts` at omo v5.1.101.

use std::collections::BTreeMap;
use std::fs;

use super::exec::{GitExec, GitExecOptions, GitExecResult, system_git_exec};

fn args(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_string()).collect()
}

#[test]
fn explicit_index_overrides_legacy_environment_index() {
    let root = tempfile::tempdir().expect("temporary directory");
    let repo = root.path().join("repo");
    fs::create_dir(&repo).expect("create repository");
    let exec = system_git_exec();
    let initialized = exec.run_in(&repo, &["init", "--quiet"]).expect("init git");
    assert_eq!(initialized.code, 0, "{}", initialized.stderr);
    fs::write(repo.join("legacy.md"), "legacy\n").expect("write legacy note");
    fs::write(repo.join("explicit.md"), "explicit\n").expect("write explicit note");
    let legacy_index = root.path().join("legacy-index");
    let explicit_index = root.path().join("explicit-index");
    let options = GitExecOptions {
        cwd: repo,
        timeout_ms: 30_000,
        env: BTreeMap::from([(
            "GIT_INDEX_FILE".to_string(),
            legacy_index.to_string_lossy().into_owned(),
        )]),
        stdin: None,
    };

    let legacy = exec
        .run(&args(&["add", "legacy.md"]), &options)
        .expect("stage through legacy index");
    let explicit = exec
        .run_with_index(&args(&["add", "explicit.md"]), &options, &explicit_index)
        .expect("stage through explicit index");
    assert_eq!((legacy.code, explicit.code), (0, 0));
    let legacy_files = exec
        .run(&args(&["ls-files"]), &options)
        .expect("read legacy index");
    let explicit_files = exec
        .run_with_index(&args(&["ls-files"]), &options, &explicit_index)
        .expect("read explicit index");

    assert_eq!(legacy_files.stdout.trim(), "legacy.md");
    assert_eq!(explicit_files.stdout.trim(), "explicit.md");
}

struct CaseInsensitiveEnvironment;

impl GitExec for CaseInsensitiveEnvironment {
    fn run(&self, argv: &[String], options: &GitExecOptions) -> std::io::Result<GitExecResult> {
        let mut normalized = options.clone();
        let index = options
            .env
            .iter()
            .rfind(|(name, _)| name.eq_ignore_ascii_case("GIT_INDEX_FILE"))
            .map(|(_, value)| value.clone());
        normalized
            .env
            .retain(|name, _| !name.eq_ignore_ascii_case("GIT_INDEX_FILE"));
        if let Some(index) = index {
            normalized.env.insert("GIT_INDEX_FILE".to_string(), index);
        }
        system_git_exec().run(argv, &normalized)
    }
}

#[test]
fn explicit_index_wins_over_case_variants_on_windows() {
    let root = tempfile::tempdir().expect("temporary directory");
    let repo = root.path().join("repo");
    fs::create_dir(&repo).expect("create repository");
    let real_git = system_git_exec();
    let initialized = real_git
        .run_in(&repo, &["init", "--quiet"])
        .expect("init git");
    assert_eq!(initialized.code, 0, "{}", initialized.stderr);
    fs::write(repo.join("explicit.md"), "explicit\n").expect("write note");

    let legacy_index = root.path().join("legacy-index");
    let explicit_index = root.path().join("explicit-index");
    let options = GitExecOptions {
        cwd: repo,
        timeout_ms: 30_000,
        env: BTreeMap::from([(
            "git_index_file".to_string(),
            legacy_index.to_string_lossy().into_owned(),
        )]),
        stdin: None,
    };
    let added = CaseInsensitiveEnvironment
        .run_with_index(&args(&["add", "explicit.md"]), &options, &explicit_index)
        .expect("stage through explicit index");
    assert_eq!(added.code, 0, "{}", added.stderr);

    let files = real_git
        .run_with_index(&args(&["ls-files"]), &options, &explicit_index)
        .expect("read explicit index");
    assert_eq!(files.code, 0, "{}", files.stderr);
    assert_eq!(files.stdout.trim(), "explicit.md");
    assert!(!legacy_index.exists());
}
