//! The ported cases of `location.test.ts`: which helper copies exist, and which of them pass the
//! signature check (design 1, addendum rows 9 and 10).

use std::path::{Path, PathBuf};

use account_core::keychain_helper::creator_handoff::desktop_runtime_candidates;
use account_core::keychain_helper::location::{
    HelperLocation, bundle_candidates, locate_helper, machine_candidates,
};
use account_core::keychain_helper::signature::SignatureVerdict;

fn verdicts(
    table: &'static [(&'static str, SignatureVerdict)],
) -> impl Fn(&Path) -> SignatureVerdict {
    move |path: &Path| {
        table
            .iter()
            .find(|(name, _)| Path::new(name) == path)
            .map_or(SignatureVerdict::Missing, |(_, verdict)| *verdict)
    }
}

#[test]
fn bundle_candidates_look_two_levels_up_from_the_bundles_own_file() {
    let bundled = Path::new("/tmp/pkg/omo-ai/dist/lib/service-auth.generated.js");
    assert_eq!(
        bundle_candidates(bundled),
        vec![
            PathBuf::from("/tmp/pkg/omo-ai/bin/darwin/omo-keychain"),
            PathBuf::from("/tmp/pkg/omo-ai/omo-keychain"),
        ]
    );
}

#[test]
fn machine_candidates_start_with_the_app_bundle_and_never_come_from_path() {
    let listed = machine_candidates("/Users/someone", "arm64");
    assert_eq!(
        listed[0],
        "/Applications/OmO.app/Contents/Resources/omo-runtime/darwin-arm64/omo-keychain"
    );
    assert!(listed[1].starts_with("/Users/someone/Applications/OmO.app/"));
    assert!(
        listed[2].starts_with("/Users/someone/.bun/install/global/node_modules/omo-ai/bin/darwin/")
    );
    assert!(listed.iter().all(|path| path.starts_with('/')));
}

#[test]
fn any_other_architecture_reads_the_x64_runtime_directory() {
    assert!(machine_candidates("/Users/someone", "x64")[0].contains("darwin-x64"));
    assert!(machine_candidates("/Users/someone", "ia32")[0].contains("darwin-x64"));
}

#[test]
fn the_rust_name_for_apple_silicon_reads_the_arm64_runtime_directory() {
    // std::env::consts::ARCH spells Apple Silicon `aarch64` and Intel `x86_64`, where upstream reads
    // process.arch's `arm64` and `x64`; both spellings must name the same directory.
    assert!(machine_candidates("/Users/someone", "aarch64")[0].contains("darwin-arm64"));
    assert!(machine_candidates("/Users/someone", "x86_64")[0].contains("darwin-x64"));
    assert!(
        desktop_runtime_candidates("/Users/someone", "aarch64")
            .iter()
            .all(|runtime| runtime.runtime.contains("darwin-arm64"))
    );
}

#[test]
fn a_missing_first_candidate_falls_through_to_the_next_valid_copy() {
    let found = locate_helper(&["/a", "/b"], verdicts(&[("/b", SignatureVerdict::Valid)]));
    assert_eq!(
        found,
        HelperLocation::Found {
            path: PathBuf::from("/b")
        }
    );
}

#[test]
fn a_candidate_failing_its_signature_check_is_never_used() {
    let found = locate_helper(
        &["/bad", "/good"],
        verdicts(&[
            ("/bad", SignatureVerdict::Invalid),
            ("/good", SignatureVerdict::Valid),
        ]),
    );
    assert_eq!(
        found,
        HelperLocation::Found {
            path: PathBuf::from("/good")
        }
    );
    let refused = locate_helper(
        &["/bad", "/missing"],
        verdicts(&[("/bad", SignatureVerdict::Invalid)]),
    );
    assert_eq!(
        refused,
        HelperLocation::Invalid {
            rejected: vec![PathBuf::from("/bad")]
        }
    );
}

#[test]
fn no_candidate_on_the_machine_means_the_helper_is_missing() {
    assert_eq!(
        locate_helper(&["/a", "/b"], verdicts(&[])),
        HelperLocation::Missing
    );
}
