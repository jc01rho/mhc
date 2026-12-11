//! Upstream plan-io evidence tests (omo 303a5b03be + fd7d1d8f2e), adapted:
//! write_plan through the mutation lock creates the self-ignoring
//! .gitignore, evidence stays out of `git status`, tracked .omo files
//! stay tracked, and a hostile evidence path never fails the save.

use std::fs;
use std::process::Command;

use ulw_loop_core::domain_types::UlwLoopPlan;
use ulw_loop_core::paths::{UlwLoopScope, ulw_loop_attempt_evidence_dir};
use ulw_loop_core::plan_io::{with_ulw_loop_mutation_lock, write_plan};

fn sample_plan() -> UlwLoopPlan {
    UlwLoopPlan {
        version: 1,
        // Upstream makePlan carries no revision, so the first save publishes
        // revisions/00000001.json (commit writes plan.revision + 1).
        revision: None,
        brief: Some("sample brief".into()),
        goals_path: ".omo/ulw-loop/goals.json".into(),
        ledger_path: ".omo/ulw-loop/ledger.jsonl".into(),
        brief_path: ".omo/ulw-loop/brief.md".into(),
        created_at: "2026-05-23T00:00:00Z".into(),
        updated_at: "2026-05-23T00:00:00Z".into(),
        ledger_reset_revision: None,
        evidence_layout_version: Some(2),
        active_goal_id: None,
        goals: vec![],
        codex_objective: None,
        codex_objective_aliases: None,
        acknowledged_driver_objectives: None,
        aggregate_completion: None,
        validation_batches: None,
        codex_goal_mode: None,
    }
}

fn git(root: &std::path::Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .expect("git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn evidence_written_after_first_plan_write_stays_out_of_git_status()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    git(root.path(), &["init", "-q"]);
    fs::create_dir_all(root.path().join(".omo/rules"))?;
    fs::write(root.path().join(".omo/rules/team.md"), "rule\n")?;
    git(root.path(), &["add", ".omo/rules/team.md"]);

    let scope = UlwLoopScope::new("s1");
    with_ulw_loop_mutation_lock(root.path(), Some(&scope), None, || {
        write_plan(root.path(), sample_plan(), Some(&scope))
    })?;

    let attempt = ulw_loop_attempt_evidence_dir("G001", 1, Some(&scope))?;
    let attempt_dir = root.path().join(&attempt);
    fs::create_dir_all(&attempt_dir)?;
    fs::write(attempt_dir.join("screenshot.png"), "png")?;

    let status = git(
        root.path(),
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert!(
        !status.lines().any(|line| line.contains(".omo/evidence")),
        "evidence must be ignored:\n{status}"
    );
    assert_eq!(
        git(root.path(), &["ls-files", ".omo/rules"]),
        ".omo/rules/team.md\n"
    );
    Ok(())
}

#[test]
fn plan_save_succeeds_and_warns_when_evidence_path_is_a_file()
-> Result<(), Box<dyn std::error::Error>> {
    let root = tempfile::tempdir()?;
    fs::create_dir_all(root.path().join(".omo"))?;
    fs::write(root.path().join(".omo/evidence"), "user data\n")?;
    // Nonblocking (omo fd7d1d8f2e): the save succeeds; the warning goes to stderr.
    write_plan(root.path(), sample_plan(), None)?;
    assert_eq!(
        fs::read_to_string(root.path().join(".omo/evidence"))?,
        "user data\n"
    );
    // The plan itself was published.
    let record = root.path().join(".omo/ulw-loop/revisions/00000001.json");
    assert!(record.is_file(), "plan revision must exist");
    Ok(())
}

#[test]
fn custom_evidence_gitignore_is_preserved_byte_for_byte() -> Result<(), Box<dyn std::error::Error>>
{
    let root = tempfile::tempdir()?;
    let evidence = root.path().join(".omo/evidence");
    fs::create_dir_all(&evidence)?;
    let custom = b"# user rules\r\n*.log\r\n!important.log";
    fs::write(evidence.join(".gitignore"), custom)?;
    write_plan(root.path(), sample_plan(), None)?;
    assert_eq!(fs::read(evidence.join(".gitignore"))?, custom);
    Ok(())
}
