//! Per-launch spell refresh.
//!
//! DIVERGENCE(pi-eni/core.ts): upstream ships the `spells/` tree inside the npm package and only ever
//! reads it. The native build has no package to carry 311 markdown files, so `--eni` clones the
//! upstream repository into the agent home, swaps the spell tree into place, and then starts the
//! session. `PI_ENI_OFFLINE=1` keeps the previous tree and skips the clone.

use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};

use crate::core::{EniPaths, count_spells_dir};

/// Owner's fork of `minpeter/pi-eni`; the branch head alone is not trusted (see [`DEFAULT_REV`]).
pub const DEFAULT_REPO: &str = "https://github.com/jc01rho/pi-eni.git";
/// The revision this port was written against (the `v0.1.11` spell tree of the npm package). Pinning
/// it keeps a later remote push from silently rewriting the prompts a session injects.
pub const DEFAULT_REV: &str = "a6653389929f5902b9543622fd4378a034516177";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncOutcome {
    Updated { spells: usize },
    Skipped { reason: String },
    Failed { reason: String },
}

impl SyncOutcome {
    pub fn is_ok(&self) -> bool {
        !matches!(self, Self::Failed { .. })
    }
}

/// `PI_ENI_OFFLINE` set to anything but an empty value or `0` disables the network fetch.
pub fn offline_from_env(value: Option<OsString>) -> bool {
    match value {
        None => false,
        Some(value) => {
            let value = value.to_string_lossy();
            let value = value.trim();
            !matches!(value, "" | "0" | "false")
        }
    }
}

pub fn is_offline() -> bool {
    offline_from_env(std::env::var_os("PI_ENI_OFFLINE"))
}

/// Unique per process: two `--eni` sessions starting together must not swap each other's clone.
fn staging_dir(paths: &EniPaths) -> PathBuf {
    paths.eni_home.join(format!(".sync-{}", std::process::id()))
}

/// Also unique per process, so a concurrent install cannot drop another session's backup.
fn backup_path(bundled: &Path) -> PathBuf {
    bundled.with_extension(format!("prev-{}", std::process::id()))
}

/// Replaces the synced tree with `source` atomically enough that a failure leaves the previous tree
/// in place: the old tree is renamed aside, the new one renamed in, and only then the copy dropped.
pub fn install_spells(source: &Path, bundled: &Path) -> std::io::Result<()> {
    if !source.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("staged spell tree missing at {}", source.display()),
        ));
    }
    let backup = backup_path(bundled);
    if backup.exists() {
        fs::remove_dir_all(&backup)?;
    }
    let had_previous = bundled.exists();
    if had_previous {
        fs::rename(bundled, &backup)?;
    }
    if let Err(error) = fs::rename(source, bundled) {
        if had_previous && fs::rename(&backup, bundled).is_err() && bundled.exists() {
            // A concurrent install put its tree in place, so the backup can never be restored; drop it
            // instead of leaving a `prev-<pid>` tree that only the next sweep would find.
            let _ = fs::remove_dir_all(&backup);
        }
        return Err(error);
    }
    if had_previous {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(())
}

pub async fn refresh(paths: &EniPaths, repo: &str, timeout: Duration) -> SyncOutcome {
    if is_offline() {
        return SyncOutcome::Skipped {
            reason: "PI_ENI_OFFLINE is set".to_owned(),
        };
    }
    let staging = staging_dir(paths);
    if let Err(error) = fs::create_dir_all(&staging) {
        return SyncOutcome::Failed {
            reason: format!("cannot create {}: {error}", staging.display()),
        };
    }
    let repo_dir = staging.join("repo");
    if repo_dir.exists() {
        let _ = fs::remove_dir_all(&repo_dir);
    }

    let mut command = git_command();
    command
        .args(NO_CREDENTIAL_HELPER)
        .args(["clone", "--depth", "1", "--single-branch", "--quiet"])
        .arg(repo)
        .arg(&repo_dir)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let exit = match tokio::time::timeout(timeout, command.output()).await {
        Err(_) => {
            cleanup(&staging);
            return SyncOutcome::Failed {
                reason: format!("git clone timed out after {}s", timeout.as_secs()),
            };
        }
        Ok(Err(error)) => {
            cleanup(&staging);
            return SyncOutcome::Failed {
                reason: format!("cannot run git: {error}"),
            };
        }
        Ok(Ok(output)) => output,
    };
    if !exit.status.success() {
        let stderr = String::from_utf8_lossy(&exit.stderr).trim().to_owned();
        cleanup(&staging);
        return SyncOutcome::Failed {
            reason: if stderr.is_empty() {
                format!("git clone exited with {}", exit.status)
            } else {
                format!("git clone failed: {stderr}")
            },
        };
    }

    if let Err(reason) = pin_revision(&repo_dir, DEFAULT_REV, timeout).await {
        cleanup(&staging);
        return SyncOutcome::Failed {
            reason: format!("cannot pin the spell tree to {DEFAULT_REV}: {reason}"),
        };
    }

    let staged = repo_dir.join("spells");
    if !staged.is_dir() {
        cleanup(&staging);
        return SyncOutcome::Failed {
            reason: "upstream checkout has no spells/ directory".to_owned(),
        };
    }
    let spells = count_spells_dir(&staged);
    if spells == 0 {
        cleanup(&staging);
        return SyncOutcome::Failed {
            reason: "upstream spell tree is empty".to_owned(),
        };
    }
    if let Err(error) = install_spells(&staged, &paths.bundled_spell_dir) {
        cleanup(&staging);
        return SyncOutcome::Failed {
            reason: format!("cannot install spell tree: {error}"),
        };
    }
    cleanup(&staging);
    SyncOutcome::Updated { spells }
}

fn cleanup(staging: &Path) {
    let _ = fs::remove_dir_all(staging);
}

/// Brings the shallow clone onto `rev`. A branch clone only carries the branch head, so the pinned
/// commit is fetched by object id whenever the two differ; GitHub serves a reachable commit by id.
async fn pin_revision(repo_dir: &Path, rev: &str, timeout: Duration) -> Result<(), String> {
    let head = git_capture(&git_args(repo_dir, &["rev-parse", "HEAD"]), timeout).await?;
    if head == rev {
        return Ok(());
    }
    git_capture(
        &git_args(
            repo_dir,
            &["fetch", "--depth", "1", "--quiet", "origin", rev],
        ),
        timeout,
    )
    .await?;
    git_capture(
        &git_args(repo_dir, &["checkout", "--quiet", "--detach", "FETCH_HEAD"]),
        timeout,
    )
    .await?;
    Ok(())
}

/// Every git child is built here. A clone of a repository that 404s or turned private makes git ask
/// for a username on `/dev/tty`, which `Stdio::null()` cannot close; that question would hold the
/// terminal of a background sync for the whole timeout and a credential helper could raise a window.
/// The caller's repository-selecting environment is cleared as well, so `-C` decides which repository
/// is touched even when mhc runs inside a hook or another tool's shell.
fn git_command() -> tokio::process::Command {
    let mut command = tokio::process::Command::new("git");
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_ASKPASS")
        .stdin(Stdio::null())
        .kill_on_drop(true);
    command
}

const NO_CREDENTIAL_HELPER: [&str; 2] = ["-c", "credential.helper="];

fn git_args(repo_dir: &Path, args: &[&str]) -> Vec<OsString> {
    let mut out: Vec<OsString> = NO_CREDENTIAL_HELPER
        .iter()
        .map(|arg| OsString::from(*arg))
        .collect();
    out.push(OsString::from("-C"));
    out.push(repo_dir.as_os_str().to_owned());
    out.extend(args.iter().map(|arg| OsString::from(*arg)));
    out
}

async fn git_capture(args: &[OsString], timeout: Duration) -> Result<String, String> {
    let mut command = git_command();
    command
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    match tokio::time::timeout(timeout, command.output()).await {
        Err(_) => Err(format!("git timed out after {}s", timeout.as_secs())),
        Ok(Err(error)) => Err(format!("cannot run git: {error}")),
        Ok(Ok(output)) if output.status.success() => {
            Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
        }
        Ok(Ok(output)) => {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
            Err(if stderr.is_empty() {
                format!("git exited with {}", output.status)
            } else {
                stderr
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_source_is_the_owner_fork_pinned_to_a_commit() {
        assert_eq!(DEFAULT_REPO, "https://github.com/jc01rho/pi-eni.git");
        assert_eq!(DEFAULT_REV.len(), 40, "a revision must be a full commit id");
        assert!(
            DEFAULT_REV.chars().all(|c| c.is_ascii_hexdigit()),
            "a revision must be hexadecimal"
        );
    }

    #[test]
    fn every_git_call_disables_the_credential_helper() {
        let args = git_args(Path::new("/tmp/x"), &["rev-parse", "HEAD"]);
        let rendered: Vec<String> = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(rendered[..3], ["-c", "credential.helper=", "-C"]);
        assert_eq!(rendered[rendered.len() - 2..], ["rev-parse", "HEAD"]);
    }

    #[test]
    fn offline_flag_ignores_empty_and_false_values() {
        assert!(!offline_from_env(None));
        assert!(!offline_from_env(Some(OsString::from(""))));
        assert!(!offline_from_env(Some(OsString::from("0"))));
        assert!(!offline_from_env(Some(OsString::from("false"))));
        assert!(offline_from_env(Some(OsString::from("1"))));
        assert!(offline_from_env(Some(OsString::from("yes"))));
    }

    #[test]
    fn install_replaces_the_previous_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bundled = dir.path().join("spells");
        let staged = dir.path().join("staged");
        fs::create_dir_all(bundled.join("old")).expect("old");
        fs::write(bundled.join("old/a.md"), "old").expect("old file");
        fs::create_dir_all(staged.join("new")).expect("new");
        fs::write(staged.join("new/b.md"), "new").expect("new file");

        install_spells(&staged, &bundled).expect("install");
        assert!(!bundled.join("old").exists());
        assert_eq!(
            fs::read_to_string(bundled.join("new/b.md")).expect("new file"),
            "new"
        );
        assert!(!backup_path(&bundled).exists());
    }

    #[test]
    fn failed_install_keeps_the_previous_tree() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bundled = dir.path().join("spells");
        fs::create_dir_all(bundled.join("old")).expect("old");
        fs::write(bundled.join("old/a.md"), "old").expect("old file");

        let missing = dir.path().join("missing");
        assert!(install_spells(&missing, &bundled).is_err());
        assert_eq!(
            fs::read_to_string(bundled.join("old/a.md")).expect("kept"),
            "old"
        );
    }
}
