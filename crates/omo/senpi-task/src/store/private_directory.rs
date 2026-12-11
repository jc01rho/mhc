//! `store/private-directory.ts` (omo#12194): create missing directories 0700 whatever the umask.
//!
//! The task store index lock is the first writer of `<agentDir>/rpc` on a fresh agent dir; under
//! umask 0002 a plain recursive mkdir left it 0775 and the RPC host refused it as part of its key
//! root. Only directories this call created are re-moded: an existing directory (or one another
//! process created first) keeps its mode, so a loose directory this process did not make is still
//! refused by the key-root check. The missing parents come from a metadata walk that stops at the
//! filesystem root, never from a recursive mkdir's report (which need not spell a Windows path the
//! same way).

use std::path::{Path, PathBuf};

#[cfg(unix)]
const PRIVATE_DIRECTORY_MODE: u32 = 0o700;

pub fn ensure_private_directory(directory: &Path) -> std::io::Result<()> {
    for missing in missing_directories(directory) {
        match create_private_directory(&missing) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(
                        &missing,
                        std::fs::Permissions::from_mode(PRIVATE_DIRECTORY_MODE),
                    )?;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn create_private_directory(directory: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(PRIVATE_DIRECTORY_MODE);
        builder.create(directory)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(directory)
    }
}

fn missing_directories(directory: &Path) -> Vec<PathBuf> {
    let absolute = std::path::absolute(directory).unwrap_or_else(|_| directory.to_path_buf());
    let mut missing = Vec::new();
    let mut current: Option<&Path> = Some(&absolute);
    while let Some(path) = current {
        if std::fs::symlink_metadata(path).is_ok() {
            break;
        }
        missing.push(path.to_path_buf());
        current = path.parent();
    }
    missing.reverse();
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_missing_directories_0700_and_keeps_existing_modes() {
        let root = tempfile::tempdir().expect("tempdir");
        let nested = root.path().join("rpc").join("tasks");
        ensure_private_directory(&nested).expect("ensure");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for dir in [root.path().join("rpc"), nested.clone()] {
                let mode = std::fs::metadata(&dir)
                    .expect("metadata")
                    .permissions()
                    .mode();
                assert_eq!(mode & 0o777, 0o700, "{}", dir.display());
            }
        }
        let loose = root.path().join("loose");
        std::fs::create_dir(&loose).expect("mkdir loose");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o775))
                .expect("chmod loose");
        }
        ensure_private_directory(&loose).expect("ensure existing");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&loose)
                .expect("metadata")
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o775);
        }
        let _ = &nested;
    }
}
