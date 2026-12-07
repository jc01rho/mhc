#![cfg(unix)]

use std::path::{Path, PathBuf};

fn scratch(label: &str) -> PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let dir = std::env::temp_dir().join(format!(
        "maho-private-dir-{label}-{}-{nanos}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&dir);
    dir
}

fn create_0700(dir: &Path) {
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    if let Err(error) = builder.create(dir) {
        panic!("create 0700 dir {}: {error}", dir.display());
    }
}

#[test]
fn creates_an_owner_only_directory() {
    use std::os::unix::fs::PermissionsExt;
    let root = scratch("create");
    let dir = root.join("private");
    if let Err(error) = std::fs::create_dir(&root) {
        panic!("create root: {error}");
    }
    let outcome = maho_ext_api::private_dir::create_private_dir(&dir);
    let mode = std::fs::metadata(&dir)
        .ok()
        .map(|metadata| metadata.permissions().mode() & 0o777);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(outcome, Some(()));
    assert_eq!(mode, Some(0o700));
}

#[test]
fn accepts_an_existing_directory_that_is_already_private() {
    let root = scratch("existing");
    let dir = root.join("private");
    create_0700(&root);
    create_0700(&dir);
    let outcome = maho_ext_api::private_dir::create_private_dir(&dir);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(outcome, Some(()));
}

#[test]
fn refuses_a_group_or_world_writable_directory() {
    use std::os::unix::fs::PermissionsExt;
    for mode in [0o770, 0o707, 0o777] {
        let root = scratch("shared");
        let dir = root.join(format!("shared-{mode:o}"));
        create_0700(&root);
        if let Err(error) = std::fs::create_dir(&dir) {
            panic!("create dir: {error}");
        }
        if let Err(error) = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)) {
            panic!("chmod {mode:o}: {error}");
        }
        let outcome = maho_ext_api::private_dir::create_private_dir(&dir);
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(outcome, None, "mode {mode:o} must be refused");
    }
}

#[test]
fn refuses_a_symlink_even_when_it_points_at_a_private_directory() {
    let root = scratch("symlink");
    let real = root.join("real");
    let link = root.join("link");
    create_0700(&root);
    create_0700(&real);
    if let Err(error) = std::os::unix::fs::symlink(&real, &link) {
        panic!("symlink: {error}");
    }
    let outcome = maho_ext_api::private_dir::create_private_dir(&link);
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(outcome, None);
}

#[test]
fn refuses_a_regular_file_in_place_of_the_directory() {
    let root = scratch("file");
    let path = root.join("file");
    create_0700(&root);
    if let Err(error) = std::fs::write(&path, b"not a dir") {
        panic!("write file: {error}");
    }
    let outcome = maho_ext_api::private_dir::create_private_dir(&path);
    let still_a_file = path.is_file();
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(outcome, None);
    assert!(still_a_file);
}
