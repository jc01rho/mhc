//! Owner-only cache folders for content the permission system may trust (bundled skills).

use std::path::Path;

/// Create `dir` (mode 0700 on unix), or accept an existing directory only when its owner and
/// permissions make it safe to trust. Symlinks and non-directories are refused.
pub fn create_private_dir(dir: &Path) -> Option<()> {
    if let Ok(metadata) = std::fs::symlink_metadata(dir) {
        return private_dir_of_this_user(&metadata, dir);
    }
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let mut builder = builder;
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).ok()?;
    private_dir_of_this_user(&std::fs::symlink_metadata(dir).ok()?, dir)
}

#[cfg(unix)]
fn private_dir_of_this_user(metadata: &std::fs::Metadata, dir: &Path) -> Option<()> {
    use std::os::unix::fs::MetadataExt;
    if !metadata.file_type().is_dir() || metadata.mode() & 0o022 != 0 {
        return None;
    }
    private_dir_for_uid(metadata, effective_uid(dir))
}

#[cfg(unix)]
fn private_dir_for_uid(metadata: &std::fs::Metadata, uid: Option<u32>) -> Option<()> {
    use std::os::unix::fs::MetadataExt;
    (metadata.file_type().is_dir() && metadata.uid() == uid? && metadata.mode() & 0o022 == 0)
        .then_some(())
}

#[cfg(not(unix))]
fn private_dir_of_this_user(metadata: &std::fs::Metadata, _dir: &Path) -> Option<()> {
    metadata.file_type().is_dir().then_some(())
}

#[cfg(unix)]
fn effective_uid(dir: &Path) -> Option<u32> {
    let temp = std::env::temp_dir();
    [Some(temp.as_path()), dir.parent(), Some(dir)]
        .into_iter()
        .flatten()
        .find_map(probe_created_uid)
        .or_else(|| {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata("/proc/self")
                .ok()
                .map(|metadata| metadata.uid())
        })
}

#[cfg(unix)]
fn probe_created_uid(parent: &Path) -> Option<u32> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_PROBE: AtomicU64 = AtomicU64::new(0);
    let path = parent.join(format!(
        ".maho-private-dir-uid-{}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?
            .as_nanos(),
        NEXT_PROBE.fetch_add(1, Ordering::Relaxed)
    ));
    let probe = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .ok()?;
    let uid = probe.metadata().ok().map(|metadata| metadata.uid());
    drop(probe);
    if let Err(error) = std::fs::remove_file(&path) {
        eprintln!("failed to remove private directory owner probe: {error}");
        return None;
    }
    uid
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::PathBuf;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "maho-private-dir-test-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("system clock")
                    .as_nanos()
            ));
            std::fs::create_dir(&path).expect("create test directory");
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            if let Err(error) = std::fs::remove_dir_all(&self.0) {
                if std::thread::panicking() {
                    eprintln!("failed to remove test directory: {error}");
                } else {
                    panic!("failed to remove test directory: {error}");
                }
            }
        }
    }

    #[test]
    fn refuses_untrusted_directory_owners_modes_and_symlinks() {
        let root = TestDir::new();
        let dir = root.0.join("private");
        assert_eq!(create_private_dir(&dir), Some(()));
        let metadata = std::fs::metadata(&dir).expect("directory metadata");
        assert_eq!(metadata.mode() & 0o077, 0);
        assert_eq!(
            private_dir_for_uid(&metadata, Some(metadata.uid().wrapping_add(1))),
            None
        );

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o750))
            .expect("set trusted mode");
        assert_eq!(create_private_dir(&dir), Some(()));
        for mode in [0o720, 0o702] {
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode))
                .expect("set untrusted mode");
            assert_eq!(create_private_dir(&dir), None);
        }

        let link = root.0.join("link");
        symlink(&dir, &link).expect("create symlink");
        assert_eq!(create_private_dir(&link), None);
        let file = root.0.join("file");
        std::fs::write(&file, b"not a directory").expect("create file");
        assert_eq!(create_private_dir(&file), None);
    }

    #[test]
    fn trusted_existing_directory_is_refused_while_learning_the_owner_fails() {
        let root = TestDir::new();
        let dir = root.0.join("existing");
        assert_eq!(create_private_dir(&dir), Some(()));
        let metadata = std::fs::metadata(&dir).expect("directory metadata");
        assert_eq!(private_dir_for_uid(&metadata, None), None);
        assert_eq!(
            private_dir_for_uid(&metadata, Some(metadata.uid())),
            Some(())
        );
    }
}
