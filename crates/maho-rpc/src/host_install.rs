//! Which install a host runs, and whether it is still on disk (senpi `host-install.ts` and `host-install-rule.ts`,
//! senpi#7086). `runtimeBuildId` is a content digest, so two installs of one build at different paths share it: a host
//! started from one keeps serving when the other asks. That is right while the serving install exists (two live
//! installs must not hand the host back and forth) and wrong once it is gone, because the host then runs a deleted
//! tree. [`install_gone_replaces`] is the one rule every handover path asks.
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInstall {
    /// The runtime root this process loaded: a compiled host is its own executable.
    pub path: PathBuf,
    pub present: bool,
}

/// Whether another install of the serving host's engine may replace it. Only a host that reports its install gone is
/// replaced; a present install, or a host that does not report one, keeps serving.
pub fn install_gone_replaces(install_present: Option<bool>) -> bool {
    install_present == Some(false)
}

/// The runtime root this process loaded, read once: on Linux the executable link of a process whose binary was
/// removed names a path that no longer exists, so it is resolved while the install is still there.
pub fn running_install_path() -> Option<PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| {
        crate::runtime_build_id::loaded_runtime_source()
            .ok()
            .map(|source| source.root)
    })
    .clone()
}

pub fn read_host_install(path: PathBuf) -> HostInstall {
    let present = path.exists();
    HostInstall { path, present }
}

/// This process's install as it is now: its path and whether it is still on disk.
pub fn current_host_install() -> Option<HostInstall> {
    running_install_path().map(read_host_install)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_reported_gone_install_is_replaced() {
        assert!(install_gone_replaces(Some(false)));
        assert!(!install_gone_replaces(Some(true)));
        assert!(!install_gone_replaces(None));
    }

    #[test]
    fn an_install_is_present_until_its_path_is_removed() {
        let dir = tempfile::tempdir().expect("tempdir");
        let binary = dir.path().join("omo");
        std::fs::write(&binary, "build").expect("write");
        assert!(read_host_install(binary.clone()).present);
        std::fs::remove_file(&binary).expect("remove");
        assert_eq!(
            read_host_install(binary.clone()),
            HostInstall {
                path: binary,
                present: false
            }
        );
        assert_eq!(
            current_host_install().map(|install| install.present),
            Some(true)
        );
    }
}
