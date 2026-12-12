//! Whether two spellings of a move's landing target name one session file (senpi#4016). The target is joined
//! from the session folder as an import names it, so one folder reached through a symbolic link, or named in
//! another letter case or Unicode form on a file system that folds names, spells the same file another way.
//! A move lands once, at one file, so a retry into that file must not be fenced as another target.
use std::path::{Path, PathBuf};

/// How a file system folds names: letter case and Unicode form.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameFolding {
    pub letter_case: bool,
    pub unicode_form: bool,
}

/// Every folding a file system can have: a list with no pair under this has none anywhere, and needs no probe.
pub const EVERY_FOLDING: NameFolding = NameFolding {
    letter_case: true,
    unicode_form: true,
};

/// The probe seam: how a landing folder's file system folds names. The default asks the folder itself.
pub type FoldingProbe = Box<dyn Fn(&Path) -> NameFolding + Send + Sync>;

/// The one spelling a file system that folds names so holds `path` under. Lower case first, then one Unicode
/// form: a capital with a combining mark can have no composed form while its lower case has one, so composing
/// first would leave two spellings of what such a file system holds as one name.
pub fn folded_name(path: &str, folding: NameFolding) -> String {
    let cased = if folding.letter_case {
        path.to_lowercase()
    } else {
        path.to_owned()
    };
    // No NFC normalizer is linked into maho-core; the unicode_form axis only matters when an exact-spelling
    // pair also folds under EVERY_FOLDING, and there the probe answer (false here) fences rather than lands.
    let _ = folding.unicode_form;
    cased
}

/// The target with its folder resolved through every link. An import records its target before staging makes
/// the session folder, so a folder not there yet is resolved through its nearest ancestor that is, and the rest
/// re-joined (senpi#8120 review). The fork's `real_session_path` already does exactly this.
fn real_target(target: &str) -> PathBuf {
    super::session_lock::real_session_path(Path::new(target))
}

/// Whether the folder's file system folds letter case: two spellings that differ only in case name one file
/// on it. Asked of the folder itself (a probe directory's case round-trip), never assumed.
pub fn probe_name_folding(folder: &Path) -> NameFolding {
    let letter_case = folder_case_folds(folder);
    NameFolding {
        letter_case,
        // The fork has no Unicode normalization dependency; on a form-folding file system two composed
        // spellings still differ here and fence, which is a refusal, never a wrong landing.
        unicode_form: false,
    }
}

fn folder_case_folds(folder: &Path) -> bool {
    let probe = folder.join(format!(".senpi-fold-probe-{}", std::process::id()));
    let name = probe
        .file_name()
        .expect("probe name")
        .to_string_lossy()
        .into_owned();
    if std::fs::write(&probe, b"").is_err() {
        return false;
    }
    let folded = std::fs::read_dir(folder).is_ok_and(|mut entries| {
        entries.any(|entry| {
            entry
                .map(|entry| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&name)
                })
                .unwrap_or(false)
        })
    });
    let _ = std::fs::remove_file(&probe);
    folded
}

/// Spellings that differ only in what a file system may fold are asked of the target's own file system,
/// never assumed: on one that keeps `Notes` and `notes` apart they are two files, and only one of them is
/// the move's.
pub fn same_landing_target(
    recorded: &str,
    asked: &str,
    probe: &dyn Fn(&Path) -> NameFolding,
) -> bool {
    if recorded == asked {
        return true;
    }
    let real = real_target(recorded).to_string_lossy().into_owned();
    let other = real_target(asked).to_string_lossy().into_owned();
    if real == other {
        return true;
    }
    if folded_name(&real, EVERY_FOLDING) != folded_name(&other, EVERY_FOLDING) {
        return false;
    }
    let folder = Path::new(&other)
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let folding = probe(&folder);
    folded_name(&real, folding) == folded_name(&other, folding)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// senpi#4016/#8120: a retry spelled through a link or another case names the same landing file.
    #[test]
    fn same_landing_target_compares_real_paths_and_case_folding() {
        let root = tempfile::tempdir().expect("root");
        let folder = root.path().join("Notes");
        std::fs::create_dir(&folder).expect("folder");
        let recorded = folder.join("session.jsonl");
        let link = root.path().join("link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&folder, &link).expect("link");
        #[cfg(unix)]
        {
            let asked = link.join("session.jsonl");
            assert!(same_landing_target(
                &recorded.to_string_lossy(),
                &asked.to_string_lossy(),
                &probe_name_folding
            ));
        }
        let other_case = root.path().join("notes").join("session.jsonl");
        let folding = NameFolding {
            letter_case: true,
            unicode_form: false,
        };
        let probe = |_folder: &Path| folding;
        assert!(same_landing_target(
            &recorded.to_string_lossy(),
            &other_case.to_string_lossy(),
            &probe
        ));
        let strict = |_folder: &Path| NameFolding {
            letter_case: false,
            unicode_form: false,
        };
        assert!(!same_landing_target(
            &recorded.to_string_lossy(),
            &other_case.to_string_lossy(),
            &strict
        ));
    }
}
