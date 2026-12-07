//! omo `test-support-home.test.ts` (with its fixture): a test that times out is abandoned, not
//! stopped, so its call can still write into its home after the home was removed, and a
//! recursive mkdir recreates the directory. Bun runs the fixture in a child test process to see
//! the preload's teardown find no leftover; here the teardown is `remove_registered_homes`, and
//! the late write is made on the spot. One case holds both halves, so a threaded runner never
//! interleaves two sweeps.

use std::fs;

use super::support::{remove_registered_homes, temporary_home};

#[test]
fn the_teardown_removes_a_home_a_late_write_recreated_and_leaves_a_running_one_alone() {
    let running = temporary_home();
    fs::write(running.path().join("state"), "kept").expect("a file in the running home");

    let home = temporary_home();
    let path = home.path().to_path_buf();
    assert!(path.is_dir());
    assert!(
        path.file_name()
            .is_some_and(|name| name.to_string_lossy().starts_with("omo-login-test-"))
    );

    drop(home);
    assert!(!path.exists());

    fs::create_dir_all(path.join("custody")).expect("the late write recreates the home");
    fs::write(path.join("custody").join("log.jsonl"), "{}\n").expect("the late write");
    assert!(path.exists());

    assert_eq!(remove_registered_homes(), 1);
    assert!(!path.exists());
    assert_eq!(remove_registered_homes(), 0);
    assert_eq!(
        fs::read_to_string(running.path().join("state")).expect("the running home is intact"),
        "kept"
    );
}
