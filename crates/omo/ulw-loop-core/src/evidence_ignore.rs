//! Keep `.omo/evidence` out of git with a self-ignoring `.gitignore`
//! (omo 303a5b03be, fd7d1d8f2e). QA artifacts land in the user's own
//! repository and can grow large; a `.gitignore` containing `*` inside
//! that directory keeps untracked artifacts out of `git status` without
//! touching the repository's own ignore rules or anything else under
//! `.omo/` the user may track. Setup is nonblocking: any failure warns
//! on stderr and never fails the state save that triggered it.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

/// Best-effort `.omo/evidence/.gitignore` setup. Never panics and never
/// overwrites an existing file; refuses symlinked or non-directory
/// `.omo` / `.omo/evidence` segments without following them.
pub fn ensure_evidence_ignored(repo_root: impl AsRef<Path>) {
    if let Err(error) = ensure_evidence_ignored_inner(repo_root.as_ref()) {
        eprintln!("[ulw-loop] could not set up .omo/evidence/.gitignore: {error}");
    }
}

fn ensure_evidence_ignored_inner(repo_root: &Path) -> std::io::Result<()> {
    let workspace = repo_root.join(".omo");
    let root = workspace.join("evidence");
    // Upstream order (fd7d1d8f2e): lstat `.omo`, mkdir `evidence` tolerating
    // EEXIST, lstat `evidence`, then a `wx` write tolerating EEXIST.
    // symlink_metadata is lstat: a symlinked segment is never followed.
    //
    // Threat model (review LOW 9): upstream is intentionally path-based with
    // no fd-relative openat/O_NOFOLLOW, and this port keeps that contract.
    // The lstat + `wx` (create_new) sequence ensures an existing symlink or
    // file at `.omo/evidence` or a pre-existing `.gitignore` is never
    // written through; a hostile actor racing the directory between the
    // lstat and the open could still redirect creation, which matches the
    // accepted upstream residual risk in the user's own working tree.
    if !fs::symlink_metadata(&workspace)?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            ".omo is not a real directory",
        ));
    }
    if let Err(error) = fs::create_dir(&root)
        && error.kind() != std::io::ErrorKind::AlreadyExists
    {
        return Err(error);
    }
    if !fs::symlink_metadata(&root)?.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            ".omo/evidence is not a real directory",
        ));
    }
    // create_new is the `wx` flag: an existing custom .gitignore is preserved byte-for-byte.
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(".gitignore"))
    {
        Ok(mut file) => file.write_all(b"*\n"),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> tempfile::TempDir {
        tempfile::tempdir().expect("tempdir")
    }

    #[test]
    fn creates_self_ignoring_gitignore() {
        let root = repo();
        // The caller (plan commit) has always published `.omo/ulw-loop` by now;
        // upstream lstats `.omo` and only warns when it is missing.
        std::fs::create_dir_all(root.path().join(".omo")).expect("mkdir .omo");
        ensure_evidence_ignored(root.path());
        let ignore = root.path().join(".omo/evidence/.gitignore");
        assert_eq!(std::fs::read_to_string(&ignore).expect("ignore"), "*\n");
    }

    #[test]
    fn preserves_custom_gitignore_byte_for_byte() {
        let root = repo();
        let evidence = root.path().join(".omo/evidence");
        std::fs::create_dir_all(&evidence).expect("mkdir");
        let custom = b"# user rules\r\n*.log\r\n!important.log";
        std::fs::write(evidence.join(".gitignore"), custom).expect("write custom");
        ensure_evidence_ignored(root.path());
        assert_eq!(
            std::fs::read(evidence.join(".gitignore")).expect("read back"),
            custom
        );
    }

    #[test]
    fn file_at_evidence_path_is_left_unchanged() {
        let root = repo();
        let omo = root.path().join(".omo");
        std::fs::create_dir_all(&omo).expect("mkdir .omo");
        std::fs::write(omo.join("evidence"), "user data\n").expect("write file");
        ensure_evidence_ignored(root.path());
        assert_eq!(
            std::fs::read_to_string(omo.join("evidence")).expect("read file"),
            "user data\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_at_evidence_path_is_not_followed() {
        let root = repo();
        let outside = root.path().join("outside");
        std::fs::create_dir_all(&outside).expect("mkdir outside");
        let omo = root.path().join(".omo");
        std::fs::create_dir_all(&omo).expect("mkdir .omo");
        std::os::unix::fs::symlink(&outside, omo.join("evidence")).expect("symlink");
        ensure_evidence_ignored(root.path());
        assert!(
            std::fs::read_dir(&outside)
                .expect("read outside")
                .next()
                .is_none(),
            "symlink target must stay empty"
        );
        assert!(
            std::fs::symlink_metadata(omo.join("evidence"))
                .expect("lstat")
                .file_type()
                .is_symlink()
        );
    }
}
