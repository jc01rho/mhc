use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use account_core::keychain_helper::{
    HelperLocation, SignatureVerdict, bundle_candidates, locate_helper, machine_candidates,
};

fn verdicts(table: BTreeMap<&'static str, SignatureVerdict>) -> Vec<PathBuf> {
    table.keys().map(PathBuf::from).collect()
}

fn verdict_of<'a>(
    table: &'a BTreeMap<&'static str, SignatureVerdict>,
) -> impl Fn(&Path) -> std::io::Result<SignatureVerdict> + 'a {
    move |path: &Path| {
        Ok(table
            .get(path.to_string_lossy().as_ref())
            .copied()
            .unwrap_or(SignatureVerdict::Missing))
    }
}

#[test]
fn bundle_candidates_are_two_levels_up_with_the_bin_darwin_copy_first() {
    let module = Path::new("/tmp/pkg/omo-ai/bin/lib/service-auth.generated.js");
    assert_eq!(
        bundle_candidates(module).expect("candidates"),
        [
            PathBuf::from("/tmp/pkg/omo-ai/bin/darwin/omo-keychain"),
            PathBuf::from("/tmp/pkg/omo-ai/omo-keychain"),
        ]
    );

    let runtime = Path::new("/tmp/App/omo-runtime/darwin-arm64/plugin/extensions/omo-feedback.js");
    assert_eq!(
        bundle_candidates(runtime).expect("candidates"),
        [
            PathBuf::from("/tmp/App/omo-runtime/darwin-arm64/bin/darwin/omo-keychain"),
            PathBuf::from("/tmp/App/omo-runtime/darwin-arm64/omo-keychain"),
        ]
    );
}

#[test]
fn machine_candidates_start_with_the_app_bundle_and_never_use_path_or_env() {
    let arm = machine_candidates(Path::new("/Users/someone"), "arm64");
    assert_eq!(
        arm[0],
        PathBuf::from(
            "/Applications/OmO.app/Contents/Resources/omo-runtime/darwin-arm64/omo-keychain"
        )
    );
    assert!(
        machine_candidates(Path::new("/Users/someone"), "x64")[0]
            .to_string_lossy()
            .contains("darwin-x64")
    );
    assert!(arm.iter().all(|path| path.is_absolute()));
    assert_eq!(
        arm[2],
        PathBuf::from(
            "/Users/someone/.bun/install/global/node_modules/omo-ai/bin/darwin/omo-keychain"
        )
    );
}

#[test]
fn a_missing_first_candidate_falls_through_to_the_next_valid_copy() {
    let table = BTreeMap::from([("/b", SignatureVerdict::Valid)]);
    let candidates = verdicts(table.clone());
    assert_eq!(
        locate_helper(&candidates, &verdict_of(&table)).expect("locate"),
        HelperLocation::Found(PathBuf::from("/b"))
    );
}

#[test]
fn a_candidate_failing_its_signature_is_never_used_but_a_later_verified_one_is() {
    let mixed = BTreeMap::from([
        ("/bad", SignatureVerdict::Invalid),
        ("/good", SignatureVerdict::Valid),
    ]);
    assert_eq!(
        locate_helper(&verdicts(mixed.clone()), &verdict_of(&mixed)).expect("locate"),
        HelperLocation::Found(PathBuf::from("/good"))
    );

    let only_bad = BTreeMap::from([("/bad", SignatureVerdict::Invalid)]);
    assert_eq!(
        locate_helper(&verdicts(only_bad.clone()), &verdict_of(&only_bad)).expect("locate"),
        HelperLocation::Invalid(vec![PathBuf::from("/bad")])
    );
}

#[test]
fn no_candidate_on_the_machine_leaves_the_helper_missing() {
    let table: BTreeMap<&str, SignatureVerdict> = BTreeMap::new();
    let candidates = vec![PathBuf::from("/a"), PathBuf::from("/b")];
    assert_eq!(
        locate_helper(&candidates, &verdict_of(&table)).expect("locate"),
        HelperLocation::Missing
    );
}
