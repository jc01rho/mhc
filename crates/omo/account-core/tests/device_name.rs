use account_core::{Platform, UNNAMED, device_name, device_platform, is_generated_device_name};

#[test]
fn strips_format_characters_and_hangul_fillers() {
    let name = device_name(
        "host\u{200D}\u{202E}\u{00AD}\u{2060}\u{E0001}\u{3164}\u{115F}\u{1160}\u{FFA0}\n\u{2028}\u{2029}",
    );
    assert_eq!(name, "host");
}

#[test]
fn is_the_machine_name_without_macos_local_suffix() {
    assert_eq!(
        device_name("Studio-MacBook-Air.local"),
        "Studio-MacBook-Air"
    );
    assert_eq!(device_name("build-box"), "build-box");
}

#[test]
fn always_yields_a_nonempty_bounded_valid_name() {
    let forbidden = [
        '\u{200D}', '\u{3164}', '\u{115F}', '\u{1160}', '\u{FFA0}', '\u{2028}', '\u{2029}', '\n',
    ];
    for input in [
        "",
        " \u{200D}\u{3164} ",
        &"a".repeat(100),
        &"😀".repeat(100),
    ] {
        let name = device_name(input);
        assert_eq!(name, name.trim());
        assert!(name.chars().count() <= 64);
        assert!(name.chars().any(|c| !c.is_whitespace()));
        assert!(!name.chars().any(|c| forbidden.contains(&c)));
    }
}

#[test]
fn recognizes_generated_names() {
    assert!(is_generated_device_name("omo CLI on build-box"));
    assert!(is_generated_device_name("OmO Desktop on build-box"));
    assert!(is_generated_device_name(UNNAMED));
    assert!(!is_generated_device_name("person-chosen-label-9f3e2a"));
}

#[test]
fn platform_matches_the_build_target() {
    let platform = device_platform().expect("supported platform");
    #[cfg(target_os = "macos")]
    assert_eq!(platform, Platform::Macos);
    #[cfg(target_os = "linux")]
    assert_eq!(platform, Platform::Linux);
    #[cfg(target_os = "windows")]
    assert_eq!(platform, Platform::Windows);
}
