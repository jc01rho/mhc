//! The omo-owned Python bytecode cache default and its age prune (upstream
//! `extension/python-bytecode-cache.ts`, #11389).
//!
//! Shell children inherit the provisioned environment: a bundled skill's Python must not write
//! `__pycache__` into a signed app (#11373), so bytecode goes to `<user cache>/omo-senpi/pycache`
//! unless the user set either variable, even to an empty string. With a prefix set, CPython
//! ignores existing `__pycache__` folders and compiles the stdlib into the prefix for every
//! interpreter, and nothing removed old entries; [`prune_python_bytecode_cache`] bounds that.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use maho_omo_comment_checker::resolver::default_comment_checker_cache_dir;

use crate::scheduler::DeferredTask;

/// A bytecode file nobody read or rewrote for this long belongs to a checkout or interpreter that is gone.
pub const PYTHON_BYTECODE_MAX_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
/// One prune visits at most this many entries, so a huge cache costs a bounded slice of one startup.
pub const PYTHON_BYTECODE_PRUNE_MAX_ENTRIES: usize = 20_000;

/// Options for [`prune_python_bytecode_cache`]; defaults mirror upstream.
#[derive(Debug, Clone, Copy, Default)]
pub struct PruneOptions {
    pub now: Option<SystemTime>,
    pub max_age_ms: Option<u64>,
    pub max_entries: Option<usize>,
}

/// What one prune visited and removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PruneResult {
    pub visited: usize,
    pub removed: usize,
}

/// Shell children inherit this environment: a bundled skill's Python must not write
/// `__pycache__` into a signed app (#11373), so bytecode goes to `<user cache>/omo-senpi/pycache`
/// unless the user set either variable, even to an empty string. Returns the prefix only when omo
/// chose it: a prefix the user picked is never omo's to prune. `read` looks up one environment
/// variable (the provisioning reader in production).
pub fn owned_python_bytecode_prefix(read: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    if read("PYTHONDONTWRITEBYTECODE").is_some() || read("PYTHONPYCACHEPREFIX").is_some() {
        return None;
    }
    let env: BTreeMap<String, String> = ["XDG_CACHE_HOME", "LOCALAPPDATA", "APPDATA"]
        .into_iter()
        .filter_map(|name| Some((name.to_owned(), read(name)?)))
        .collect();
    let platform = if cfg!(windows) { "win32" } else { "linux" };
    let cache_dir = default_comment_checker_cache_dir(platform, Some(&env), Some("omo-senpi"));
    Some(cache_dir.parent()?.join("pycache"))
}

/// Removes bytecode under `root` that nothing read or wrote within `max_age_ms` (#11389), then
/// the directories that leaves empty; `root` itself stays. CPython ignores existing
/// `__pycache__` folders once a prefix is set, so every interpreter compiles the stdlib into the
/// prefix and nothing else ever removes it. Links are never followed, and another engine pruning
/// the same tree at once only makes an entry vanish early.
pub fn prune_python_bytecode_cache(root: &Path, options: PruneOptions) -> PruneResult {
    let now = options.now.unwrap_or_else(SystemTime::now);
    let max_age = Duration::from_millis(options.max_age_ms.unwrap_or(PYTHON_BYTECODE_MAX_AGE_MS));
    let cutoff = now.checked_sub(max_age).unwrap_or(SystemTime::UNIX_EPOCH);
    let mut budget = PruneBudget {
        left: options
            .max_entries
            .unwrap_or(PYTHON_BYTECODE_PRUNE_MAX_ENTRIES),
        visited: 0,
        removed: 0,
    };
    prune_dir(root, cutoff, &mut budget);
    PruneResult {
        visited: budget.visited,
        removed: budget.removed,
    }
}

struct PruneBudget {
    left: usize,
    visited: usize,
    removed: usize,
}

fn prune_dir(dir: &Path, cutoff: SystemTime, budget: &mut PruneBudget) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if budget.left == 0 {
            return;
        }
        budget.left -= 1;
        budget.visited += 1;
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            prune_dir(&path, cutoff, budget);
            if budget.left > 0 {
                std::fs::remove_dir(&path).ok();
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        // A file whose age cannot be read is never assumed stale.
        let Some(freshest) = [metadata.accessed().ok(), metadata.modified().ok()]
            .into_iter()
            .flatten()
            .max()
        else {
            continue;
        };
        if freshest >= cutoff {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            budget.removed += 1;
        }
    }
}

/// The deferred task compose schedules once per process when omo chose the prefix.
pub fn prune_task(root: PathBuf) -> DeferredTask {
    // The prune is blocking file I/O over up to PYTHON_BYTECODE_PRUNE_MAX_ENTRIES entries: it runs on its
    // own thread, not on whichever thread delivers deferred work (a Tokio worker, or the UI at first paint).
    Box::new(move || {
        std::thread::spawn(move || {
            prune_python_bytecode_cache(&root, PruneOptions::default());
        });
    })
}

static PRUNE_SCHEDULED: AtomicBool = AtomicBool::new(false);

/// True for the first caller in this process only: the prune is scheduled once per process, however
/// many times the extension registers (reloads, several sessions).
pub fn claim_process_prune() -> bool {
    !PRUNE_SCHEDULED.swap(true, Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn bytecode(path: &Path, at: SystemTime) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, "pyc").expect("write");
        let file = std::fs::File::options()
            .write(true)
            .open(path)
            .expect("open");
        file.set_times(std::fs::FileTimes::new().set_accessed(at).set_modified(at))
            .expect("set times");
    }

    fn ago(now: SystemTime, ms: u64) -> SystemTime {
        now.checked_sub(Duration::from_millis(ms))
            .expect("past time")
    }

    #[test]
    fn prune_removes_only_stale_files_and_the_directories_they_leave_empty() {
        // given: stale and fresh bytecode under the prefix, and a stale file outside it.
        let now = SystemTime::now();
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = dir.path().join("pycache");
        let stale = prefix.join("old/checkout/mod.cpython-312.pyc");
        let fresh = prefix.join("usr/lib/os.cpython-313.pyc");
        let outside = dir.path().join("outside.pyc");
        bytecode(&stale, ago(now, PYTHON_BYTECODE_MAX_AGE_MS + 60_000));
        bytecode(&fresh, ago(now, 60_000));
        bytecode(&outside, ago(now, PYTHON_BYTECODE_MAX_AGE_MS * 2));

        // when
        let result = prune_python_bytecode_cache(
            &prefix,
            PruneOptions {
                now: Some(now),
                ..PruneOptions::default()
            },
        );

        // then: only the stale file and the directories it leaves empty go; the fresh file,
        // the outside file and the root stay.
        assert_eq!(result.removed, 1);
        assert!(!stale.exists());
        assert!(!prefix.join("old").exists());
        assert!(fresh.exists());
        assert!(outside.exists());
        assert!(prefix.exists());
    }

    #[test]
    fn prune_stops_at_the_entry_bound() {
        let now = SystemTime::now();
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = dir.path().join("pycache");
        for name in ["a", "b", "c", "d", "e"] {
            bytecode(
                &prefix.join(format!("{name}.cpython-312.pyc")),
                ago(now, PYTHON_BYTECODE_MAX_AGE_MS + 60_000),
            );
        }
        let result = prune_python_bytecode_cache(
            &prefix,
            PruneOptions {
                now: Some(now),
                max_entries: Some(2),
                ..PruneOptions::default()
            },
        );
        assert_eq!(
            result,
            PruneResult {
                visited: 2,
                removed: 2
            }
        );
        assert_eq!(std::fs::read_dir(&prefix).expect("read").count(), 3);
    }

    #[cfg(unix)]
    #[test]
    fn prune_does_not_follow_symlinks_inside_the_prefix() {
        // given: stale-looking links inside the prefix pointing outside it.
        let now = SystemTime::now();
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = dir.path().join("pycache");
        let outside_file = dir.path().join("outside.pyc");
        let outside_dir = dir.path().join("outside-dir");
        bytecode(&outside_file, ago(now, PYTHON_BYTECODE_MAX_AGE_MS + 60_000));
        std::fs::create_dir_all(&outside_dir).expect("mkdir");
        let inside_file = outside_dir.join("mod.cpython-312.pyc");
        bytecode(&inside_file, ago(now, PYTHON_BYTECODE_MAX_AGE_MS + 60_000));
        std::fs::create_dir_all(&prefix).expect("mkdir");
        std::os::unix::fs::symlink(&outside_file, prefix.join("linked.pyc")).expect("symlink file");
        std::os::unix::fs::symlink(&outside_dir, prefix.join("linked-dir")).expect("symlink dir");

        // when
        let result = prune_python_bytecode_cache(
            &prefix,
            PruneOptions {
                now: Some(now),
                ..PruneOptions::default()
            },
        );

        // then: nothing inside the prefix was removed through the links, and both
        // targets outside it are untouched.
        assert_eq!(result.removed, 0);
        assert!(outside_file.exists());
        assert!(inside_file.exists());
        assert!(prefix.join("linked.pyc").exists());
        assert!(prefix.join("linked-dir").exists());
    }

    #[test]
    fn prune_without_a_prefix_directory_does_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let result =
            prune_python_bytecode_cache(&dir.path().join("never-created"), PruneOptions::default());
        assert_eq!(result, PruneResult::default());
    }

    #[test]
    fn the_default_prefix_is_omos_when_the_user_set_neither_variable() {
        let read = |name: &str| match name {
            "XDG_CACHE_HOME" | "LOCALAPPDATA" => Some("/cache".to_owned()),
            _ => None,
        };
        assert_eq!(
            owned_python_bytecode_prefix(&read),
            Some(Path::new("/cache").join("omo-senpi").join("pycache"))
        );
    }

    #[test]
    fn a_user_chosen_prefix_is_never_omos_to_prune() {
        for set in ["PYTHONDONTWRITEBYTECODE", "PYTHONPYCACHEPREFIX"] {
            let read = move |name: &str| match name {
                "XDG_CACHE_HOME" | "LOCALAPPDATA" => Some("/cache".to_owned()),
                n if n == set => Some(String::new()),
                _ => None,
            };
            assert_eq!(owned_python_bytecode_prefix(&read), None, "{set}");
        }
    }
}
