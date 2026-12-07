use std::path::Path;

fn mode_after_create() -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    let root = tempfile::tempdir().ok()?;
    let dir = root.path().join("private");
    maho_ext_api::private_dir::create_private_dir(&dir)?;
    std::fs::metadata(&dir)
        .ok()
        .map(|metadata| metadata.permissions().mode() & 0o777)
}

#[test]
fn creates_an_owner_only_directory() {
    assert_eq!(mode_after_create(), Some(0o700));
}

#[test]
fn accepts_an_existing_directory_that_is_already_private() {
    let root = match tempfile::tempdir() {
        Ok(root) => root,
        Err(error) => panic!("temp dir: {error}"),
    };
    let dir = root.path().join("private");
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    if let Err(error) = builder.create(&dir) {
        panic!("create 0700 dir: {error}");
    }
    assert_eq!(
        maho_ext_api::private_dir::create_private_dir(&dir),
        Some(())
    );
}

#[test]
fn refuses_a_group_or_world_writable_directory() {
    for mode in [0o770, 0o707, 0o777] {
        let root = match tempfile::tempdir() {
            Ok(root) => root,
            Err(error) => panic!("temp dir: {error}"),
        };
        let dir = root.path().join(format!("shared-{mode:o}"));
        if let Err(error) = std::fs::create_dir(&dir) {
            panic!("create dir: {error}");
        }
        use std::os::unix::fs::PermissionsExt;
        if let Err(error) = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)) {
            panic!("chmod {mode:o}: {error}");
        }
        assert_eq!(
            maho_ext_api::private_dir::create_private_dir(&dir),
            None,
            "mode {mode:o} must be refused"
        );
    }
}

#[test]
fn refuses_a_symlink_even_when_it_points_at_a_private_directory() {
    let root = match tempfile::tempdir() {
        Ok(root) => root,
        Err(error) => panic!("temp dir: {error}"),
    };
    let real = root.path().join("real");
    let mut builder = std::fs::DirBuilder::new();
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    if let Err(error) = builder.create(&real) {
        panic!("create real dir: {error}");
    }
    let link = root.path().join("link");
    if let Err(error) = std::os::unix::fs::symlink(&real, &link) {
        panic!("symlink: {error}");
    }
    assert_eq!(maho_ext_api::private_dir::create_private_dir(&link), None);
}

#[test]
fn refuses_a_regular_file_in_place_of_the_directory() {
    let root = match tempfile::tempdir() {
        Ok(root) => root,
        Err(error) => panic!("temp dir: {error}"),
    };
    let path = root.path().join("file");
    if let Err(error) = std::fs::write(&path, b"not a dir") {
        panic!("write file: {error}");
    }
    assert_eq!(maho_ext_api::private_dir::create_private_dir(&path), None);
    assert!(Path::new(&path).is_file());
}
