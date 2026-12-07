//! omo `packages/account-core/src/keychain-helper/test-preload.ts`.

use std::io;
use std::path::Path;

pub const TEST_RUN_MARK: &str = "OMO_TEST_RUN";

pub fn under_test_run(main: &str, injected_secrets: bool, test_run_mark: Option<&str>) -> bool {
    injected_secrets || test_run_mark == Some("1") || is_test_file(main)
}

fn is_test_file(main: &str) -> bool {
    let Some((stem, extension)) = main.rsplit_once('.') else {
        return false;
    };
    let extension = extension
        .strip_prefix('c')
        .or_else(|| extension.strip_prefix('m'))
        .unwrap_or(extension);
    matches!(extension, "js" | "jsx" | "ts" | "tsx")
        && (stem.ends_with(".test") || stem.ends_with(".spec"))
}

fn is_native_test_binary(path: &Path) -> bool {
    let Some(parent) = path.parent().and_then(Path::file_name) else {
        return false;
    };
    if parent != "deps" {
        return false;
    }
    let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
        return false;
    };
    name.rsplit_once('-').is_some_and(|(_, suffix)| {
        suffix.len() == 16 && suffix.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

pub fn current_test_run() -> bool {
    let main = std::env::args().next().unwrap_or_default();
    let mark = std::env::var(TEST_RUN_MARK).ok();
    under_test_run(&main, false, mark.as_deref())
        || std::env::var_os("NEXTEST_RUN_ID").is_some()
        || std::env::current_exe()
            .ok()
            .is_some_and(|path| is_native_test_binary(&path))
}

pub fn guard_helper_under_test(port: &str, injected_spawner: bool) -> io::Result<()> {
    if current_test_run() && !injected_spawner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{port} reached for the signed keychain helper in a test run"),
        ));
    }
    Ok(())
}
