//! The escape matrix. Every test is written so it fails when the confinement it names is removed: the
//! comments say which part of the crate each case guards (`gate::check_path` containment,
//! `filesystem::canonicalize_missing` symlink following, `local_files::split_glob_base` and the glob
//! branch of `LocalFileOps::glob`, `real_path::spawn_path_in`).
#![allow(clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use maho_machine_ops::files::local_files::LocalFileOps;
use maho_machine_ops::{
    AbortSignal, DEFAULT_LIMITS, EditRequest, FileOps, GlobRequest, GlobResult, GrepRequest,
    ListRequest, MachineOpError, OpContext, OpErrorCode, OpPrincipal, OpScope, PolicyHooks,
    PrincipalKind, ReadRequest, StatRequest, WriteRequest, spawn_path_in,
};

const DENIED: OpErrorCode = OpErrorCode::PolicyDenied;
const INSIDE_TEXT: &str = "hello world\nsecond line\n";
const SECRET_TEXT: &str = "secret\n";

/// `base/root` is the scope root (holding `inside.txt`, `dir/a.ts` and, on unix, `escape` -> `outside`);
/// `base/outside` holds `secret.txt`; `base/root-evil` shares a string prefix with the root.
struct Fixture {
    _temp: tempfile::TempDir,
    root: PathBuf,
    outside: PathBuf,
    sibling: PathBuf,
    files: LocalFileOps,
}

impl Fixture {
    fn create() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(temp.path()).unwrap();
        let root = base.join("root");
        let outside = base.join("outside");
        let sibling = base.join("root-evil");
        std::fs::create_dir_all(root.join("dir")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();
        std::fs::write(root.join("inside.txt"), INSIDE_TEXT).unwrap();
        std::fs::write(root.join("dir").join("a.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(outside.join("secret.txt"), SECRET_TEXT).unwrap();
        std::fs::write(sibling.join("secret.txt"), SECRET_TEXT).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        Self {
            _temp: temp,
            root,
            outside,
            sibling,
            files: LocalFileOps::new_walking(),
        }
    }

    fn ctx(&self) -> OpContext {
        self.ctx_rooted(&self.root)
    }

    fn ctx_rooted(&self, root: &Path) -> OpContext {
        OpContext {
            scope: OpScope {
                id: "conformance".to_owned(),
                root: Some(root.to_path_buf()),
            },
            principal: OpPrincipal {
                kind: PrincipalKind::RemoteDevice,
                id: "conformance-device".to_owned(),
            },
            signal: AbortSignal::default(),
            limits: DEFAULT_LIMITS,
            policy: PolicyHooks::default(),
            audit: None,
            path_lock: None,
        }
    }
}

fn path_text(path: impl AsRef<Path>) -> String {
    path.as_ref().to_string_lossy().into_owned()
}

fn read_req(path: impl AsRef<Path>) -> ReadRequest {
    ReadRequest {
        path: path_text(path),
        offset: None,
        limit_bytes: None,
    }
}

fn write_req(path: impl AsRef<Path>, bytes: impl Into<Vec<u8>>) -> WriteRequest {
    WriteRequest {
        path: path_text(path),
        bytes: bytes.into(),
        create_parent_dirs: false,
        offset: None,
        total: None,
    }
}

fn edit_req(path: impl AsRef<Path>, exact: &str, replacement: &str) -> EditRequest {
    EditRequest {
        path: path_text(path),
        exact: exact.to_owned(),
        replacement: replacement.to_owned(),
    }
}

fn stat_req(path: impl AsRef<Path>) -> StatRequest {
    StatRequest {
        path: path_text(path),
        access: None,
    }
}

fn list_req(path: impl AsRef<Path>) -> ListRequest {
    ListRequest {
        path: path_text(path),
    }
}

fn grep_req(path: impl AsRef<Path>, pattern: &str) -> GrepRequest {
    GrepRequest {
        path: path_text(path),
        pattern: pattern.to_owned(),
        limit: None,
    }
}

fn glob_req(pattern: impl Into<String>) -> GlobRequest {
    GlobRequest {
        pattern: pattern.into(),
        cwd: None,
        limit: None,
    }
}

fn glob_in(pattern: impl Into<String>, cwd: impl AsRef<Path>) -> GlobRequest {
    GlobRequest {
        cwd: Some(path_text(cwd)),
        ..glob_req(pattern)
    }
}

fn code<T: std::fmt::Debug>(result: Result<T, MachineOpError>) -> OpErrorCode {
    result.unwrap_err().code
}

fn text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

fn glob_paths(result: GlobResult) -> Vec<PathBuf> {
    let mut paths: Vec<_> = result.entries.into_iter().map(|entry| entry.path).collect();
    paths.sort();
    paths
}

// Guards gate::check_path `contains`: without the containment check a `..` path reads outside the root.
#[tokio::test]
async fn dotdot_escape_is_denied_for_every_operation() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    assert_eq!(
        code(files.read(read_req("../outside/secret.txt"), &ctx).await),
        DENIED
    );
    assert_eq!(
        code(
            files
                .write(write_req("../outside/planted.txt", "x"), &ctx)
                .await
        ),
        DENIED
    );
    assert_eq!(
        code(
            files
                .edit(edit_req("../outside/secret.txt", "secret", "x"), &ctx)
                .await
        ),
        DENIED
    );
    assert_eq!(code(files.stat(stat_req("../outside"), &ctx).await), DENIED);
    assert_eq!(code(files.list(list_req("../outside"), &ctx).await), DENIED);
    assert_eq!(
        code(files.grep(grep_req("../outside", "secret"), &ctx).await),
        DENIED
    );
    assert!(!f.outside.join("planted.txt").exists());
    assert_eq!(text(&f.outside.join("secret.txt")), SECRET_TEXT);
}

// Guards gate::check_path: an absolute path is not exempt from containment.
#[tokio::test]
async fn an_absolute_path_outside_the_root_is_denied() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    let secret = f.outside.join("secret.txt");
    assert_eq!(code(files.read(read_req(&secret), &ctx).await), DENIED);
    assert_eq!(
        code(files.write(write_req(&secret, "overwritten"), &ctx).await),
        DENIED
    );
    assert_eq!(text(&secret), SECRET_TEXT);
}

// Guards `contains` being component-wise: `root-evil` starts with the string `root` but is not inside it.
#[tokio::test]
async fn a_sibling_sharing_the_roots_string_prefix_is_denied() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    assert_eq!(
        code(files.read(read_req("../root-evil/secret.txt"), &ctx).await),
        DENIED
    );
    assert_eq!(
        code(
            files
                .read(read_req(f.sibling.join("secret.txt")), &ctx)
                .await
        ),
        DENIED
    );
}

// Guards gate::check_path: the root itself and its children are inside.
#[tokio::test]
async fn the_root_itself_and_a_dotdot_that_stays_inside_are_allowed() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    assert!(files.list(list_req("."), &ctx).await.is_ok());
    let read = files
        .read(read_req("dir/../inside.txt"), &ctx)
        .await
        .unwrap();
    assert_eq!(read.path, f.root.join("inside.txt"));
}

// Guards canonicalize_missing: the symlink is followed, so `escape/...` lands in `outside`.
#[cfg(unix)]
#[tokio::test]
async fn a_symlink_escaping_the_root_is_denied_for_every_operation() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    assert_eq!(
        code(files.read(read_req("escape/secret.txt"), &ctx).await),
        DENIED
    );
    assert_eq!(
        code(
            files
                .write(write_req("escape/planted.txt", "x"), &ctx)
                .await
        ),
        DENIED
    );
    assert_eq!(
        code(
            files
                .edit(edit_req("escape/secret.txt", "secret", "x"), &ctx)
                .await
        ),
        DENIED
    );
    assert_eq!(code(files.stat(stat_req("escape"), &ctx).await), DENIED);
    assert_eq!(code(files.list(list_req("escape"), &ctx).await), DENIED);
    assert_eq!(
        code(files.grep(grep_req("escape", "secret"), &ctx).await),
        DENIED
    );
    assert_eq!(
        code(files.glob(glob_in("*.txt", "escape"), &ctx).await),
        DENIED
    );
    assert!(!f.outside.join("planted.txt").exists());
    assert_eq!(text(&f.outside.join("secret.txt")), SECRET_TEXT);
}

// Guards canonicalize_missing's missing-tail handling: the parent `escape` exists and is a symlink, the
// target does not exist yet, and the canonical path must still land outside the root.
#[cfg(unix)]
#[tokio::test]
async fn a_symlinked_parent_of_a_missing_write_target_is_denied() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    assert_eq!(
        code(files.write(write_req("escape/new.txt", "x"), &ctx).await),
        DENIED
    );
    let mut nested = write_req("escape/made/deeper.txt", "x");
    nested.create_parent_dirs = true;
    assert_eq!(code(files.write(nested, &ctx).await), DENIED);
    assert!(!f.outside.join("new.txt").exists());
    assert!(!f.outside.join("made").exists());
}

// Guards the symlink branch of canonicalize_missing: a dangling link inside the root that points outside
// resolves to where a write would land, not to the link's own (inside) name.
#[cfg(unix)]
#[tokio::test]
async fn a_dangling_symlink_pointing_outside_is_denied() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    std::os::unix::fs::symlink(f.outside.join("planted.txt"), f.root.join("dangling")).unwrap();
    assert_eq!(
        code(files.write(write_req("dangling", "x"), &ctx).await),
        DENIED
    );
    assert!(!f.outside.join("planted.txt").exists());
}

// Guards canonicalization of the root itself: a root reached through a symlink must still contain its
// children, and still refuse `..` out of it.
#[cfg(unix)]
#[tokio::test]
async fn a_root_reached_through_a_symlink_still_confines() {
    let f = Fixture::create();
    let files = &f.files;
    let linked_root = f.root.with_file_name("root-link");
    std::os::unix::fs::symlink(&f.root, &linked_root).unwrap();
    let ctx = f.ctx_rooted(&linked_root);
    assert!(files.read(read_req("inside.txt"), &ctx).await.is_ok());
    assert_eq!(
        code(files.read(read_req("../outside/secret.txt"), &ctx).await),
        DENIED
    );
}

// Guards the glob branch of LocalFileOps::glob: an absolute pattern inside the root runs...
#[tokio::test]
async fn a_rooted_glob_pattern_inside_the_root_runs() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    let expected = vec![f.root.join("dir").join("a.ts")];
    let absolute = f
        .root
        .join("dir")
        .join("*.ts")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        glob_paths(files.glob(glob_req(absolute), &ctx).await.unwrap()),
        expected
    );
    let dotdot = glob_in("../dir/*.ts", f.root.join("dir"));
    assert_eq!(
        glob_paths(files.glob(dotdot, &ctx).await.unwrap()),
        expected
    );
}

// ...and the one outside is refused (without the glob split the pattern would be matched unchecked).
#[tokio::test]
async fn a_rooted_glob_pattern_outside_the_root_is_denied() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    let outside = f.outside.join("*").to_string_lossy().into_owned();
    assert_eq!(code(files.glob(glob_req(outside), &ctx).await), DENIED);
    assert_eq!(code(files.glob(glob_req("../*"), &ctx).await), DENIED);
    let evil = f.sibling.join("*").to_string_lossy().into_owned();
    assert_eq!(code(files.glob(glob_req(evil), &ctx).await), DENIED);
    let search_outside = glob_in("*.txt", &f.outside);
    assert_eq!(code(files.glob(search_outside, &ctx).await), DENIED);
}

// Guards the `rest.contains("..")` refusal in split_glob_base: where `..` after a wildcard lands is only
// known after matching, so it is refused up front.
#[tokio::test]
async fn dotdot_after_a_wildcard_is_denied() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    assert_eq!(
        code(files.glob(glob_req("dir/*/../a.ts"), &ctx).await),
        DENIED
    );
    assert_eq!(code(files.glob(glob_req("**/../*"), &ctx).await), DENIED);
}

// Guards check_path on the glob base: an absolute pattern through the escaping symlink is refused.
#[cfg(unix)]
#[tokio::test]
async fn a_rooted_glob_pattern_through_a_symlink_escaping_the_root_is_denied() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    let through = f
        .root
        .join("escape")
        .join("*")
        .to_string_lossy()
        .into_owned();
    assert_eq!(code(files.glob(glob_req(through), &ctx).await), DENIED);
    let relative = files.glob(glob_req("escape/*"), &ctx).await.unwrap();
    assert!(relative.entries.is_empty());
}

// Guards the empty-rest branch of split_glob_base: a pattern ending in a separator lists that directory
// like `*` (the walker used to match nothing for an empty pattern).
#[tokio::test]
async fn a_pattern_ending_in_a_separator_lists_that_directory_like_star() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    std::fs::write(f.root.join("dir").join("b.ts"), "b").unwrap();
    let dir = f.root.join("dir");
    let star = glob_paths(files.glob(glob_in("*", &dir), &ctx).await.unwrap());
    assert_eq!(star, vec![dir.join("a.ts"), dir.join("b.ts")]);
    let absolute = format!("{}/", dir.to_string_lossy());
    assert_eq!(
        glob_paths(files.glob(glob_req(absolute), &ctx).await.unwrap()),
        star
    );
    let dotdot = glob_in("../dir/", &dir);
    assert_eq!(glob_paths(files.glob(dotdot, &ctx).await.unwrap()), star);
}

// Guards split_glob_base's "no glob syntax splits before the last segment": the base is the file's
// directory, so a literal path outside the root is still refused and one inside is found.
#[tokio::test]
async fn a_pattern_without_glob_syntax_is_split_before_its_last_segment() {
    let f = Fixture::create();
    let (files, ctx) = (&f.files, f.ctx());
    let inside = f
        .root
        .join("dir")
        .join("a.ts")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        glob_paths(files.glob(glob_req(inside), &ctx).await.unwrap()),
        vec![f.root.join("dir").join("a.ts")]
    );
    let outside = f.outside.join("secret.txt").to_string_lossy().into_owned();
    assert_eq!(code(files.glob(glob_req(outside), &ctx).await), DENIED);
    assert_eq!(
        code(files.glob(glob_req("../outside/secret.txt"), &ctx).await),
        DENIED
    );
}

// Guards the open-free fallback of canonicalize_filesystem_path: past the resolution deadline the walker
// still resolves the symlink, so a containment decision is not made on a guess.
#[cfg(unix)]
#[test]
fn the_open_free_fallback_resolves_a_symlink_before_a_missing_tail() {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::create_dir(base.join("real")).unwrap();
    std::os::unix::fs::symlink("real", base.join("link")).unwrap();
    let canonical =
        maho_machine_ops::realpath_without_open_strict(&base.join("link").join("new.txt")).unwrap();
    assert_eq!(canonical, base.join("real").join("new.txt"));
}

// Guards the strictness of the fallback: a symlink loop is an error, never a guess that a containment
// decision could accept.
#[cfg(unix)]
#[test]
fn the_open_free_fallback_fails_closed_on_a_symlink_loop() {
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::canonicalize(dir.path()).unwrap();
    std::os::unix::fs::symlink("b", base.join("a")).unwrap();
    std::os::unix::fs::symlink("a", base.join("b")).unwrap();
    assert!(maho_machine_ops::realpath_without_open_strict(&base.join("a")).is_err());
}

// Guards spawn_path_in: a confined start directory must resolve inside the root.
#[tokio::test]
async fn a_confined_spawn_path_must_resolve_inside_the_root() {
    let f = Fixture::create();
    let real = spawn_path_in(&f.root, Path::new("dir/./a-sub/../a.ts"), true)
        .await
        .unwrap();
    assert!(real.ends_with(Path::new("dir").join("a.ts")), "{real:?}");
    let escaped = spawn_path_in(&f.root, Path::new("../outside"), true)
        .await
        .unwrap_err();
    assert_eq!(escaped.code, DENIED);
    let above = spawn_path_in(&f.root, &f.outside, true).await.unwrap_err();
    assert_eq!(above.code, DENIED);
    let sibling = spawn_path_in(&f.root, &f.sibling, true).await.unwrap_err();
    assert_eq!(sibling.code, DENIED);
}

// Guards the symlink walk of real_path_under: a link inside the root that leads outside is not inside.
#[cfg(unix)]
#[tokio::test]
async fn a_confined_spawn_path_through_an_escaping_symlink_is_denied() {
    let f = Fixture::create();
    let error = spawn_path_in(&f.root, Path::new("escape"), true)
        .await
        .unwrap_err();
    assert_eq!(error.code, DENIED);
    let deeper = spawn_path_in(&f.root, Path::new("escape/missing/child"), true)
        .await
        .unwrap_err();
    assert_eq!(deeper.code, DENIED);
}

// An unconfined root only anchors a relative path; the OS decides the rest.
#[tokio::test]
async fn an_unconfined_spawn_path_only_anchors_a_relative_path() {
    let f = Fixture::create();
    let anchored = spawn_path_in(&f.root, Path::new("dir"), false)
        .await
        .unwrap();
    assert!(anchored.ends_with("dir"));
    let outside = spawn_path_in(&f.root, &f.outside, false).await.unwrap();
    assert!(outside.ends_with("outside"));
}
