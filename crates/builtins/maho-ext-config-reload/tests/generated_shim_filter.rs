use maho_ext_config_reload::generated_shim_filter::exclude_generated_extension_shims;
use std::fs;

#[test]
fn generated_global_shim_is_dropped() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("extensions")).unwrap();
    let shim = root.path().join("extensions/diff.js");
    fs::write(
        &shim,
        maho_core::generated_shim_banner::generated_shim_banner(),
    )
    .unwrap();
    assert!(exclude_generated_extension_shims(&[shim], root.path()).is_empty());
}
#[test]
fn user_extension_passes_through() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("extensions")).unwrap();
    let real = root.path().join("extensions/mine.js");
    fs::write(&real, "export default () => {};\n").unwrap();
    assert_eq!(
        exclude_generated_extension_shims(std::slice::from_ref(&real), root.path()),
        [real]
    );
}
#[test]
fn replaced_shim_is_watched_again() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("extensions")).unwrap();
    let replaced = root.path().join("extensions/tps.js");
    fs::write(&replaced, "export default () => {};\n").unwrap();
    assert_eq!(
        exclude_generated_extension_shims(std::slice::from_ref(&replaced), root.path()),
        [replaced]
    );
}
#[test]
fn a_removed_default_shim_is_dropped() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("extensions")).unwrap();
    let removed = root.path().join("extensions/files.js");
    assert!(
        exclude_generated_extension_shims(std::slice::from_ref(&removed), root.path()).is_empty()
    );
}
#[test]
fn a_removed_non_default_extension_is_still_watched() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("extensions")).unwrap();
    let removed = root.path().join("extensions/mine.js");
    assert_eq!(
        exclude_generated_extension_shims(std::slice::from_ref(&removed), root.path()),
        [removed]
    );
}
#[test]
fn an_existing_default_named_extension_still_passes_through() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join("extensions")).unwrap();
    let mine = root.path().join("extensions/diff.js");
    fs::write(&mine, "export default () => {};\n").unwrap();
    assert_eq!(
        exclude_generated_extension_shims(std::slice::from_ref(&mine), root.path()),
        [mine]
    );
}
#[test]
fn paths_outside_extensions_are_never_dropped() {
    let root = tempfile::tempdir().unwrap();
    let settings = root.path().join("settings.json");
    fs::write(
        &settings,
        maho_core::generated_shim_banner::generated_shim_banner(),
    )
    .unwrap();
    assert_eq!(
        exclude_generated_extension_shims(std::slice::from_ref(&settings), root.path()),
        [settings]
    );
}
#[test]
fn a_removed_default_shim_outside_extensions_is_never_dropped() {
    let root = tempfile::tempdir().unwrap();
    let stray = root.path().join("tps.js");
    assert_eq!(
        exclude_generated_extension_shims(std::slice::from_ref(&stray), root.path()),
        [stray]
    );
}
