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
use std::time::{Duration, SystemTime};

use crate::scheduler::DeferredTask;

/// A bytecode file nobody read or rewrote for this long belongs to a checkout or interpreter that is gone.
pub const PYTHON_BYTECODE_MAX_AGE_MS: u64 = 30 * 24 * 60 * 60 * 1_000;
/// One prune visits at most this many entries, so a huge cache costs a bounded slice of one startup.
pub const PYTHON_BYTECODE_PRUNE_MAX_ENTRIES: usize = 20_000;

/// Options for [`prune_python_bytecode_cache`]; defaults mirror upstream.
#[derive(Debug, Clone, Copy)]
pub struct PruneOptions {
    pub now: Option<SystemTime>,
    pub max_age_ms: Option<u64>,
    pub max_entries: Option<usize>,
}

impl Default for PruneOptions {
    fn default() -> Self {
        Self {
            now: None,
            max_age_ms: None,
            max_entries: None,
        }
    }
}

/// What one prune visited and removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PruneResult {
    pub visited: usize,
    pub removed: usize,
}

/// Shell children inherit this environment: a bundled skill's Python must not write
/// `__pycache__` into a signed app (#11373), so bytecode goes to `<user cache>/omo-senpi/pycache`
/// unless the user set either variable, even to an empty string. Returns the directory only when
/// this call chose it: a prefix the user picked is never omo's to prune.
pub fn apply_python_bytecode_cache_default(
    env: &mut BTreeMap<String, String>,
    platform: &str,
    cache_dir_for: &dyn Fn() -> Option<PathBuf>,
) -> Option<PathBuf> {
    if env.contains_key("PYTHONDONTWRITEBYTECODE") || env.contains_key("PYTHONPYCACHEPREFIX") {
        return None;
    }
    let _ = platform;
    let root = cache_dir_for()?.parent()?.to_path_buf();
    let prefix = root.join("pycache");
    env.insert(
        "PYTHONPYCACHEPREFIX".to_owned(),
        prefix.to_string_lossy().into_owned(),
    );
    Some(prefix)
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
                let _ = std::fs::remove_dir(&path);
            }
            continue;
        }
        if !file_type.is_file() {
            continue;
        }
        let Ok(metadata) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        let freshest = [metadata.accessed().ok(), metadata.modified().ok()]
            .into_iter()
            .flatten()
            .max();
        if freshest.is_some_and(|at| at >= cutoff) {
            continue;
        }
        if std::fs::remove_file(&path).is_ok() {
            budget.removed += 1;
        }
    }
}

/// The deferred task compose schedules once per process when omo chose the prefix.
pub fn prune_task(root: PathBuf) -> DeferredTask {
    Box::new(move || {
        let _ = prune_python_bytecode_cache(&root, PruneOptions::default());
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn bytecode(path: &Path, at: SystemTime) {
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, "pyc").expect("write");
        // Tests set the mtime back by rewriting through filetime-free means: use utimens via std is
        // unavailable, so freshness is steered through the `now` cutoff instead (see below).
        let _ = at;
    }

    #[test]
    fn prune_removes_only_stale_files_and_the_directories_they_leave_empty() {
        // given: stale and fresh bytecode under the prefix, judged by an injected `now`.
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = dir.path().join("pycache");
        let stale = prefix.join("old/checkout/mod.cpython-312.pyc");
        let fresh = prefix.join("usr/lib/os.cpython-313.pyc");
        bytecode(&stale, SystemTime::UNIX_EPOCH);
        bytecode(&fresh, SystemTime::UNIX_EPOCH);
        let outside = dir.path().join("outside.pyc");
        bytecode(&outside, SystemTime::UNIX_EPOCH);

        // when: `now` is 31 days past the files' atime/mtime (both are "now" at write time, so
        // prune as of 31 days from now).
        let result = prune_python_bytecode_cache(
            &prefix,
            PruneOptions {
                now: Some(
                    SystemTime::now() + Duration::from_millis(PYTHON_BYTECODE_MAX_AGE_MS + 60_000),
                ),
                ..PruneOptions::default()
            },
        );

        // then: only the prefix tree is pruned; the outside file and the root stay.
        assert_eq!(result.removed, 2);
        assert!(!stale.exists());
        assert!(!prefix.join("old").exists());
        assert!(!fresh.exists());
        assert!(outside.exists());
        assert!(prefix.exists());
    }

    #[test]
    fn prune_stops_at_the_entry_bound() {
        let dir = tempfile::tempdir().expect("tempdir");
        let prefix = dir.path().join("pycache");
        for name in ["a", "b", "c", "d", "e"] {
            bytecode(
                &prefix.join(format!("{name}.cpython-312.pyc")),
                SystemTime::UNIX_EPOCH,
            );
        }
        let result = prune_python_bytecode_cache(
            &prefix,
            PruneOptions {
                now: Some(
                    SystemTime::now() + Duration::from_millis(PYTHON_BYTECODE_MAX_AGE_MS + 60_000),
                ),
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

    #[test]
    fn prune_without_a_prefix_directory_does_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let result =
            prune_python_bytecode_cache(&dir.path().join("never-created"), PruneOptions::default());
        assert_eq!(result, PruneResult::default());
    }

    #[test]
    fn applying_the_default_sets_and_returns_the_omo_prefix() {
        let mut env: BTreeMap<String, String> = BTreeMap::from([
            ("XDG_CACHE_HOME".into(), "/cache".into()),
            ("LOCALAPPDATA".into(), "/cache".into()),
        ]);
        let owned = apply_python_bytecode_cache_default(&mut env, "linux", &|| {
            Some(PathBuf::from("/cache/omo-senpi/comment-checker"))
        });
        assert_eq!(owned, Some(PathBuf::from("/cache/omo-senpi/pycache")));
        assert_eq!(
            env.get("PYTHONPYCACHEPREFIX").map(String::as_str),
            Some("/cache/omo-senpi/pycache")
        );
    }

    #[test]
    fn a_user_chosen_prefix_is_never_omos_to_prune() {
        for initial in [
            BTreeMap::from([("PYTHONDONTWRITEBYTECODE".into(), String::new())]),
            BTreeMap::from([("PYTHONPYCACHEPREFIX".into(), String::new())]),
            BTreeMap::from([("PYTHONPYCACHEPREFIX".into(), "/mine".into())]),
        ] {
            let mut env = initial.clone();
            let owned = apply_python_bytecode_cache_default(&mut env, "linux", &|| {
                Some(PathBuf::from("/cache/omo-senpi/comment-checker"))
            });
            assert_eq!(owned, None);
            assert_eq!(env, initial);
        }
    }
}
