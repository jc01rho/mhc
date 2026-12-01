use crate::context::MemoryIdentityContext;
use crate::transient_identity::TRANSIENT_DIRNAME;
use memory_core::identity::layout::AGENTS_DIRNAME;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

#[derive(Debug, Clone, Copy)]
pub enum FilesystemOperation {
    Read,
    Enumerate,
    Write,
}
impl FilesystemOperation {
    fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Enumerate => "enumerate",
            Self::Write => "write",
        }
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum FilesystemPolicyDecision {
    Allow,
    Deny { reason: String },
}
/// Reads the identity this component's session is bound to at the moment of the call; `None`
/// before the session binds, after it shut down, and for a resume-conflict session (never binds).
pub type BoundContextResolver = Arc<dyn Fn() -> Option<MemoryIdentityContext> + Send + Sync>;
pub struct FilesystemPolicy {
    bound: BoundContextResolver,
    /// Both memory areas under the memory root (`agents/` and `transient-runs/`), denied while unbound.
    unbound_areas: Vec<PathBuf>,
    /// Roots of the last bound identity seen, computed on its first call: a rebind recomputes.
    layout: Mutex<Option<CachedLayout>>,
}
struct CachedLayout {
    root: PathBuf,
    durable_root: PathBuf,
    layout: Arc<IdentityLayout>,
}
struct IdentityLayout {
    own_roots: Vec<PathBuf>,
    agents_roots: Vec<PathBuf>,
}
pub trait FilesystemPolicyRegistration {
    fn register_filesystem_policy(&mut self, policy: FilesystemPolicy) -> std::io::Result<()>;
}
impl FilesystemPolicyRegistration for maho_ext_api::ExtensionApi {
    fn register_filesystem_policy(&mut self, policy: FilesystemPolicy) -> std::io::Result<()> {
        // `denied_roots` is host metadata only (no engine path reads it) and the host type holds a
        // value, not a getter: it is the snapshot at registration, which at load is the unbound
        // memory areas. `check` is what enforces, and it reads the bound identity on every call.
        let denied_roots = Some(policy.denied_roots()?);
        let policy = std::sync::Arc::new(policy);
        maho_ext_api::ExtensionApi::register_filesystem_policy(
            self,
            maho_ext_api::FilesystemPolicy {
                denied_roots,
                prunes_below: None,
                excludes_entry: None,
                check: std::sync::Arc::new(move |request| {
                    let policy = policy.clone();
                    Box::pin(async move {
                        let operation = match request.operation {
                            maho_tools::filesystem_policy::FilesystemOperation::Read => {
                                FilesystemOperation::Read
                            }
                            maho_tools::filesystem_policy::FilesystemOperation::Enumerate => {
                                FilesystemOperation::Enumerate
                            }
                            maho_tools::filesystem_policy::FilesystemOperation::Write => {
                                FilesystemOperation::Write
                            }
                        };
                        match policy
                            .check(operation, &request.canonical_path)
                            .map_err(|error| maho_ext_api::ToolError::Message(error.to_string()))?
                        {
                            FilesystemPolicyDecision::Allow => {
                                Ok(maho_ext_api::FilesystemPolicyDecision::Allow)
                            }
                            FilesystemPolicyDecision::Deny { reason } => {
                                Ok(maho_ext_api::FilesystemPolicyDecision::Deny { reason })
                            }
                        }
                    })
                }),
            },
        );
        Ok(())
    }
}
#[derive(Debug, PartialEq, Eq)]
pub enum MemoryPolicyRegistration {
    Registered,
    Unsupported,
}
/// Registers the hard cross-identity filesystem policy when the host exposes the filesystem policy
/// API (pin omo#15257 `registerMemoryFilesystemPolicy`).
///
/// Registration happens once, when the extension loads: the host composes the policies its file
/// tools enforce when the runtime is built, before session_start, so a policy registered at bind
/// time is not part of that composition. The policy reads the bound identity of this component's
/// own session through `bound` on every call. With no bound identity (before the session binds,
/// after it shut down, or a resume-conflict session, which never binds) it fails closed on memory
/// only: both memory areas under `memory_root` are denied, since there is no own root to carve
/// out, and everything outside them stays allowed.
pub fn register_memory_filesystem_policy(
    api: Option<&mut dyn FilesystemPolicyRegistration>,
    bound: BoundContextResolver,
    memory_root: &Path,
) -> std::io::Result<MemoryPolicyRegistration> {
    let Some(api) = api else {
        return Ok(MemoryPolicyRegistration::Unsupported);
    };
    api.register_filesystem_policy(build_memory_filesystem_policy(bound, memory_root)?)?;
    Ok(MemoryPolicyRegistration::Registered)
}
pub fn build_memory_filesystem_policy(
    bound: BoundContextResolver,
    memory_root: &Path,
) -> std::io::Result<FilesystemPolicy> {
    let memory_root = resolve_path(memory_root)?;
    Ok(FilesystemPolicy {
        bound,
        unbound_areas: stable_roots(&[
            memory_root.join(AGENTS_DIRNAME),
            memory_root.join(TRANSIENT_DIRNAME),
        ]),
        layout: Mutex::new(None),
    })
}
fn identity_layout(context: &MemoryIdentityContext) -> std::io::Result<IdentityLayout> {
    let own = resolve_path(&context.identity_paths.root)?;
    let agents = own.parent().unwrap_or(Path::new("/")).to_path_buf();
    // A one-shot run binds a transient root; its durable root is still its own (a write-denied
    // session must not write either).
    let durable = resolve_path(&context.durable_root)?;
    Ok(IdentityLayout {
        own_roots: stable_roots(&[own, durable]),
        agents_roots: stable_roots(&[agents]),
    })
}
fn foreign_identity_roots(context: &MemoryIdentityContext) -> std::io::Result<Vec<PathBuf>> {
    let own = resolve_path(&context.identity_paths.root)?;
    let agents = own.parent().unwrap_or(Path::new("/"));
    let mut foreign = Vec::new();
    match std::fs::read_dir(agents) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry?;
                if entry.file_name() != std::ffi::OsStr::new(&context.identity) {
                    foreign.push(entry.path());
                }
            }
        }
        Err(error) if missing(&error) => {}
        Err(error) => return Err(error),
    }
    Ok(stable_roots(&foreign))
}
fn cross_identity_denial(operation: FilesystemOperation, path: &Path) -> FilesystemPolicyDecision {
    FilesystemPolicyDecision::Deny {
        reason: format!(
            "cross-identity memory access denied: {} {}",
            operation.name(),
            path.display()
        ),
    }
}
impl FilesystemPolicy {
    /// The unbound memory areas while unbound, else the bound identity's sibling identities, read
    /// from the filesystem at call time.
    pub fn denied_roots(&self) -> std::io::Result<Vec<PathBuf>> {
        match (self.bound)() {
            None => Ok(self.unbound_areas.clone()),
            Some(context) => foreign_identity_roots(&context),
        }
    }
    fn layout_of(&self, context: &MemoryIdentityContext) -> std::io::Result<Arc<IdentityLayout>> {
        let mut cached = self.layout.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = cached.as_ref()
            && known.root == context.identity_paths.root
            && known.durable_root == context.durable_root
        {
            return Ok(known.layout.clone());
        }
        let layout = Arc::new(identity_layout(context)?);
        *cached = Some(CachedLayout {
            root: context.identity_paths.root.clone(),
            durable_root: context.durable_root.clone(),
            layout: layout.clone(),
        });
        Ok(layout)
    }
    pub fn check(
        &self,
        operation: FilesystemOperation,
        path: &Path,
    ) -> std::io::Result<FilesystemPolicyDecision> {
        let target = resolve_path(path)?;
        let Some(context) = (self.bound)() else {
            // Fail closed on memory only: no own root to carve out, nothing outside is touched.
            return Ok(
                if self.unbound_areas.iter().any(|area| within(area, &target)) {
                    cross_identity_denial(operation, path)
                } else {
                    FilesystemPolicyDecision::Allow
                },
            );
        };
        if matches!(operation, FilesystemOperation::Read)
            && crate::project_memory_grants::is_granted_project_memory_read(&context, &target)
        {
            return Ok(FilesystemPolicyDecision::Allow);
        }
        let layout = self.layout_of(&context)?;
        if layout.own_roots.iter().any(|root| within(root, &target)) {
            // A memory-write-denied session reads its own identity root but never writes it.
            if context.memory_write_denied && matches!(operation, FilesystemOperation::Write) {
                return Ok(FilesystemPolicyDecision::Deny {
                    reason: crate::write_policy::memory_write_denied_message(&format!(
                        "write {}",
                        path.display()
                    )),
                });
            }
            return Ok(FilesystemPolicyDecision::Allow);
        }
        if layout.agents_roots.iter().any(|root| within(root, &target)) {
            return Ok(cross_identity_denial(operation, path));
        }
        Ok(FilesystemPolicyDecision::Allow)
    }
}
pub(crate) fn resolve_path(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let mut result = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                result.pop();
            }
            other => result.push(other.as_os_str()),
        }
    }
    Ok(result)
}
// ENOENT or ENOTDIR, as upstream guard.ts / policy-guard.ts.
fn missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}
pub(crate) fn canonicalize_from_nearest_existing(target: &Path) -> Option<PathBuf> {
    let mut candidate = target.to_path_buf();
    let mut segments = Vec::new();
    loop {
        match std::fs::symlink_metadata(&candidate) {
            Ok(_) => {
                let mut result = std::fs::canonicalize(&candidate).ok()?;
                for segment in segments.iter().rev() {
                    result.push(segment);
                }
                return resolve_path(&result).ok();
            }
            Err(error) if missing(&error) => {
                segments.push(candidate.file_name()?.to_os_string());
                candidate = candidate.parent()?.to_path_buf();
            }
            Err(_) => return None,
        }
    }
}
pub(crate) fn stable_roots(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for path in paths {
        for root in [Some(path.clone()), canonicalize_from_nearest_existing(path)]
            .into_iter()
            .flatten()
        {
            if !roots.contains(&root) {
                roots.push(root);
            }
        }
    }
    roots
}
pub(crate) fn within(root: &Path, target: &Path) -> bool {
    let Ok(relative) = target.strip_prefix(root) else {
        return false;
    };
    !relative.to_string_lossy().starts_with("..")
}
#[cfg(test)]
mod tests {
    use super::*;
    use maho_tools::filesystem_policy::FilesystemOperation as HostOperation;
    use memory_core::identity::layout::build_identity_paths;
    fn context(root: &Path) -> MemoryIdentityContext {
        context_for(root, "own")
    }
    fn context_for(root: &Path, identity: &str) -> MemoryIdentityContext {
        let paths = build_identity_paths(root, identity);
        MemoryIdentityContext::new(
            identity.into(),
            paths,
            crate::binding::MemorySessionBinding {
                identity: identity.into(),
                repo_path_hash: "hash".into(),
                bound_at: 1.0,
            },
        )
    }
    /// A resolver over a slot the test rebinds, standing in for the component's session map.
    fn slot_resolver(slot: &Arc<Mutex<Option<MemoryIdentityContext>>>) -> BoundContextResolver {
        let slot = slot.clone();
        Arc::new(move || slot.lock().unwrap().clone())
    }
    /// A policy whose session is bound to `context` for its whole life; the memory root is `root`.
    fn bound_policy(root: &Path, context: &MemoryIdentityContext) -> FilesystemPolicy {
        let context = context.clone();
        build_memory_filesystem_policy(Arc::new(move || Some(context.clone())), root).unwrap()
    }
    fn native_api(root: &Path) -> maho_ext_api::ExtensionApi {
        maho_ext_api::ExtensionApi::new(
            maho_ext_api::LoadedExtension::new("memory", root.into(), Default::default()),
            Default::default(),
            Default::default(),
            Default::default(),
        )
    }
    async fn host_check(
        policy: &maho_ext_api::FilesystemPolicy,
        operation: HostOperation,
        path: PathBuf,
    ) -> maho_ext_api::FilesystemPolicyDecision {
        (policy.check)(maho_ext_api::FilesystemPolicyRequest {
            operation,
            canonical_path: path,
            tool_name: "read".into(),
        })
        .await
        .unwrap()
    }
    #[tokio::test]
    async fn policy_registered_before_bind_denies_memory_then_carves_out_the_bound_identity() {
        let root = tempfile::tempdir().unwrap();
        let identity = context(root.path());
        let agents = root.path().join(AGENTS_DIRNAME);
        let transient = root.path().join(TRANSIENT_DIRNAME);
        let foreign = agents.join("foreign");
        std::fs::create_dir_all(&foreign).unwrap();
        let slot = Arc::new(Mutex::new(None));
        let mut api = native_api(root.path());
        // Load time: no session has bound yet.
        assert_eq!(
            register_memory_filesystem_policy(Some(&mut api), slot_resolver(&slot), root.path())
                .unwrap(),
            MemoryPolicyRegistration::Registered
        );
        let policies = api.registered.filesystem_policies.clone();
        assert_eq!(policies.len(), 1);
        let metadata = policies[0].denied_roots.clone().unwrap();
        assert!(metadata.contains(&agents));
        assert!(metadata.contains(&transient));
        let own_file = identity.identity_paths.repo.join("system/persona.md");
        let foreign_file = foreign.join("repo/system/persona.md");
        let transient_file = transient.join("run-1/agents/own/repo/notes.md");
        for operation in [
            HostOperation::Read,
            HostOperation::Write,
            HostOperation::Enumerate,
        ] {
            for path in [&own_file, &foreign_file, &transient_file, &agents] {
                assert!(matches!(
                    host_check(&policies[0], operation, path.clone()).await,
                    maho_ext_api::FilesystemPolicyDecision::Deny { .. }
                ));
            }
            for path in [root.path().join("outside.md"), root.path().to_path_buf()] {
                assert_eq!(
                    host_check(&policies[0], operation, path).await,
                    maho_ext_api::FilesystemPolicyDecision::Allow
                );
            }
        }
        // The session binds after registration: the same policy now judges by that identity.
        *slot.lock().unwrap() = Some(identity.clone());
        assert_eq!(api.registered.filesystem_policies.len(), 1);
        assert_eq!(
            host_check(&policies[0], HostOperation::Read, own_file.clone()).await,
            maho_ext_api::FilesystemPolicyDecision::Allow
        );
        assert_eq!(
            host_check(
                &policies[0],
                HostOperation::Write,
                identity.identity_paths.worktrees.join("run/new.md")
            )
            .await,
            maho_ext_api::FilesystemPolicyDecision::Allow
        );
        for operation in [
            HostOperation::Read,
            HostOperation::Write,
            HostOperation::Enumerate,
        ] {
            assert_eq!(
                host_check(&policies[0], operation, foreign_file.clone()).await,
                maho_ext_api::FilesystemPolicyDecision::Deny {
                    reason: format!(
                        "cross-identity memory access denied: {} {}",
                        FilesystemOperation::from_host(operation).name(),
                        foreign_file.display()
                    )
                }
            );
        }
        // The session shut down: memory is denied again until the next bind.
        *slot.lock().unwrap() = None;
        assert!(matches!(
            host_check(&policies[0], HostOperation::Read, own_file).await,
            maho_ext_api::FilesystemPolicyDecision::Deny { .. }
        ));
    }
    impl FilesystemOperation {
        fn from_host(operation: HostOperation) -> Self {
            match operation {
                HostOperation::Read => Self::Read,
                HostOperation::Enumerate => Self::Enumerate,
                HostOperation::Write => Self::Write,
            }
        }
    }
    #[test]
    fn unbound_policy_denies_both_memory_areas_and_allows_everything_outside() {
        let root = tempfile::tempdir().unwrap();
        let own = context(root.path());
        let policy = build_memory_filesystem_policy(Arc::new(|| None), root.path()).unwrap();
        let agents = root.path().join(AGENTS_DIRNAME);
        let transient_file = root
            .path()
            .join(TRANSIENT_DIRNAME)
            .join("run-1/agents/own/repo/notes.md");
        for (operation, path) in [
            (
                FilesystemOperation::Read,
                agents.join("foreign/repo/persona.md"),
            ),
            (
                FilesystemOperation::Write,
                agents.join("foreign/repo/persona.md"),
            ),
            (
                FilesystemOperation::Read,
                own.identity_paths.repo.join("persona.md"),
            ),
            (FilesystemOperation::Enumerate, agents.clone()),
            (FilesystemOperation::Read, transient_file),
        ] {
            assert_eq!(
                policy.check(operation, &path).unwrap(),
                cross_identity_denial(operation, &path)
            );
        }
        assert_eq!(
            policy
                .check(FilesystemOperation::Read, &root.path().join("outside.md"))
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
        assert_eq!(
            policy
                .check(FilesystemOperation::Enumerate, root.path())
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
        assert!(policy.denied_roots().unwrap().contains(&agents));
    }
    #[test]
    fn rebinding_to_another_identity_moves_the_carve_out() {
        let root = tempfile::tempdir().unwrap();
        let first = context_for(root.path(), "first");
        let second = context_for(root.path(), "second");
        let slot = Arc::new(Mutex::new(Some(first.clone())));
        let policy = build_memory_filesystem_policy(slot_resolver(&slot), root.path()).unwrap();
        let first_file = first.identity_paths.repo.join("persona.md");
        let second_file = second.identity_paths.repo.join("persona.md");
        assert_eq!(
            policy
                .check(FilesystemOperation::Read, &first_file)
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
        assert!(matches!(
            policy
                .check(FilesystemOperation::Read, &second_file)
                .unwrap(),
            FilesystemPolicyDecision::Deny { .. }
        ));
        *slot.lock().unwrap() = Some(second);
        assert!(matches!(
            policy
                .check(FilesystemOperation::Read, &first_file)
                .unwrap(),
            FilesystemPolicyDecision::Deny { .. }
        ));
        assert_eq!(
            policy
                .check(FilesystemOperation::Read, &second_file)
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
    }
    #[test]
    fn foreign_read_write_have_stable_reasons() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let foreign = context
            .identity_paths
            .root
            .parent()
            .unwrap()
            .join("foreign/repo/persona.md");
        let policy = bound_policy(root.path(), &context);
        for operation in [FilesystemOperation::Read, FilesystemOperation::Write] {
            assert_eq!(
                policy.check(operation, &foreign).unwrap(),
                FilesystemPolicyDecision::Deny {
                    reason: format!(
                        "cross-identity memory access denied: {} {}",
                        operation.name(),
                        foreign.display()
                    )
                }
            );
        }
    }
    #[test]
    fn enumeration_of_agents_and_foreign_root_denied() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let policy = bound_policy(root.path(), &context);
        let agents = context.identity_paths.root.parent().unwrap();
        for path in [agents.to_path_buf(), agents.join("foreign")] {
            assert!(matches!(
                policy.check(FilesystemOperation::Enumerate, &path).unwrap(),
                FilesystemPolicyDecision::Deny { .. }
            ));
        }
    }
    #[test]
    fn own_repo_and_worktree_operations_allowed() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let policy = bound_policy(root.path(), &context);
        for (operation, path) in [
            (
                FilesystemOperation::Read,
                context.identity_paths.repo.join("new.md"),
            ),
            (
                FilesystemOperation::Write,
                context.identity_paths.worktrees.join("run/new.md"),
            ),
            (
                FilesystemOperation::Enumerate,
                context.identity_paths.root.clone(),
            ),
        ] {
            assert_eq!(
                policy.check(operation, &path).unwrap(),
                FilesystemPolicyDecision::Allow
            );
        }
    }
    #[test]
    fn outside_agents_path_allowed() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let policy = bound_policy(root.path(), &context);
        assert_eq!(
            policy
                .check(FilesystemOperation::Read, &root.path().join("outside.md"))
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
    }
    #[test]
    fn write_denied_session_reads_but_never_writes_its_own_root() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path()).with_memory_write_denied(true);
        let policy = bound_policy(root.path(), &context);
        for path in [
            context.identity_paths.repo.join("system/persona.md"),
            context.identity_paths.worktrees.join("run/new.md"),
        ] {
            assert!(matches!(
                policy.check(FilesystemOperation::Write, &path).unwrap(),
                FilesystemPolicyDecision::Deny { reason }
                    if reason.starts_with(crate::write_policy::MEMORY_WRITE_DENIED_CODE)
            ));
            assert_eq!(
                policy.check(FilesystemOperation::Read, &path).unwrap(),
                FilesystemPolicyDecision::Allow
            );
        }
        assert_eq!(
            policy
                .check(FilesystemOperation::Write, &root.path().join("outside.md"))
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
    }
    #[test]
    fn sibling_created_after_registration_is_denied() {
        let root = tempfile::tempdir().unwrap();
        let context = context(root.path());
        let policy = bound_policy(root.path(), &context);
        let sibling = context
            .identity_paths
            .root
            .parent()
            .unwrap()
            .join("intruder/repo/persona.md");
        std::fs::create_dir_all(sibling.parent().unwrap()).unwrap();
        std::fs::write(&sibling, "intruder").unwrap();
        assert!(matches!(
            policy
                .check(
                    FilesystemOperation::Read,
                    &std::fs::canonicalize(sibling).unwrap()
                )
                .unwrap(),
            FilesystemPolicyDecision::Deny { .. }
        ));
    }
    #[test]
    fn foreign_and_new_sibling_denied_own_and_outside_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        let agents = context.identity_paths.root.parent().unwrap();
        std::fs::create_dir_all(agents.join("foreign")).unwrap();
        let policy = bound_policy(dir.path(), &context);
        let denied_roots = policy.denied_roots().unwrap();
        assert!(denied_roots.contains(&agents.join("foreign")));
        assert!(!denied_roots.contains(&context.identity_paths.root));
        for operation in [
            FilesystemOperation::Read,
            FilesystemOperation::Write,
            FilesystemOperation::Enumerate,
        ] {
            for path in [
                agents.to_path_buf(),
                agents.join("foreign/repo/a"),
                agents.join("new/repo/a"),
            ] {
                assert!(matches!(
                    policy.check(operation, &path).unwrap(),
                    FilesystemPolicyDecision::Deny { .. }
                ));
            }
            for path in [
                context.identity_paths.repo.clone(),
                context.identity_paths.worktrees.clone(),
                dir.path().join("outside"),
            ] {
                assert_eq!(
                    policy.check(operation, &path).unwrap(),
                    FilesystemPolicyDecision::Allow
                );
            }
        }
    }
    #[test]
    fn registration_without_the_policy_api_is_unsupported_bound_or_not() {
        let dir = tempfile::tempdir().unwrap();
        let bound = context(dir.path());
        assert_eq!(
            register_memory_filesystem_policy(None, Arc::new(|| None), dir.path()).unwrap(),
            MemoryPolicyRegistration::Unsupported
        );
        assert_eq!(
            register_memory_filesystem_policy(
                None,
                Arc::new(move || Some(bound.clone())),
                dir.path()
            )
            .unwrap(),
            MemoryPolicyRegistration::Unsupported
        );
    }
    #[cfg(unix)]
    #[test]
    fn symlinked_missing_identity_roots_match_canonical_targets() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let context = context(&alias);
        let policy = bound_policy(&alias, &context);
        let own = context.identity_paths.root.strip_prefix(&alias).unwrap();
        assert_eq!(
            policy
                .check(
                    FilesystemOperation::Read,
                    &real.join(own).join("repo/new.md")
                )
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
        let agents = real.join(own.parent().unwrap());
        assert!(matches!(
            policy
                .check(
                    FilesystemOperation::Read,
                    &agents.join("foreign/repo/new.md")
                )
                .unwrap(),
            FilesystemPolicyDecision::Deny { .. }
        ));
    }
    /// omo#15341: the host canonicalises request paths with `std::fs::canonicalize`, which on Windows
    /// is the native GetFinalPathNameByHandleW resolution and expands 8.3 short names (a runner's
    /// TEMP is `C:\Users\RUNNER~1\...`). The roots come from the same call, so a memory root given in
    /// its lexical (possibly short, possibly symlinked) form still contains the canonical target.
    #[test]
    fn unbound_areas_contain_targets_under_the_canonical_memory_root() {
        let root = tempfile::tempdir().unwrap();
        let policy = build_memory_filesystem_policy(Arc::new(|| None), root.path()).unwrap();
        let canonical = std::fs::canonicalize(root.path()).unwrap();
        for area in [AGENTS_DIRNAME, TRANSIENT_DIRNAME] {
            let target = canonical.join(area).join("own").join("repo").join("new.md");
            assert!(matches!(
                policy.check(FilesystemOperation::Read, &target).unwrap(),
                FilesystemPolicyDecision::Deny { .. }
            ));
        }
        assert_eq!(
            policy
                .check(FilesystemOperation::Read, &canonical.join("outside.md"))
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
    }
    #[cfg(unix)]
    #[test]
    fn unbound_areas_under_a_symlinked_memory_root_match_canonical_targets() {
        let dir = tempfile::tempdir().unwrap();
        let real = std::fs::canonicalize(dir.path()).unwrap().join("real");
        std::fs::create_dir_all(&real).unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink(&real, &alias).unwrap();
        let policy = build_memory_filesystem_policy(Arc::new(|| None), &alias).unwrap();
        for path in [
            real.join(AGENTS_DIRNAME).join("own/repo/new.md"),
            real.join(TRANSIENT_DIRNAME)
                .join("run/agents/own/repo/new.md"),
        ] {
            assert!(matches!(
                policy.check(FilesystemOperation::Read, &path).unwrap(),
                FilesystemPolicyDecision::Deny { .. }
            ));
        }
        assert_eq!(
            policy
                .check(FilesystemOperation::Read, &real.join("outside.md"))
                .unwrap(),
            FilesystemPolicyDecision::Allow
        );
    }
}
