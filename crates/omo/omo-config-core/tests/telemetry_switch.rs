use omo_config_core::{OmoConfigEnv, StdReadFileSystem, is_telemetry_switched_off_in_user_config};

#[test]
fn user_telemetry_switch_reads_only_the_root_of_the_preferred_home_file() {
    let cases = [
        (
            "JSONC comments and trailing commas",
            Some("// user\n{\"telemetry\":{\"enabled\":false,},}"),
            None,
            true,
        ),
        (
            "JSON fallback",
            None,
            Some("{\"telemetry\":{\"enabled\":false}}"),
            true,
        ),
        (
            "JSONC takes precedence",
            Some("{}"),
            Some("{\"telemetry\":{\"enabled\":false}}"),
            false,
        ),
        (
            "enabled true",
            Some("{\"telemetry\":{\"enabled\":true}}"),
            None,
            false,
        ),
        ("missing key", Some("{}"), None, false),
        (
            "profile only",
            Some("{\"profiles\":{\"work\":{\"telemetry\":{\"enabled\":false}}}}"),
            None,
            false,
        ),
        (
            "product key only",
            Some("{\"[opencode]\":{\"telemetry\":{\"enabled\":false}}}"),
            None,
            false,
        ),
        (
            "invalid JSONC",
            Some("{\"telemetry\":{\"enabled\":false"),
            None,
            false,
        ),
        ("no file", None, None, false),
        (
            "wrong type",
            Some("{\"telemetry\":{\"enabled\":\"false\"}}"),
            None,
            false,
        ),
        (
            "profile cannot override root",
            Some(
                "{\"telemetry\":{\"enabled\":false},\"profiles\":{\"work\":{\"telemetry\":{\"enabled\":true}}}}",
            ),
            None,
            true,
        ),
    ];

    for (description, jsonc, json, expected) in cases {
        let home = tempfile::tempdir().expect("isolated home");
        let directory = home.path().join(".omo");
        std::fs::create_dir(&directory).expect("config directory");
        if let Some(content) = jsonc {
            std::fs::write(directory.join("omo.jsonc"), content).expect("JSONC fixture");
        }
        if let Some(content) = json {
            std::fs::write(directory.join("omo.json"), content).expect("JSON fixture");
        }
        let mut env = OmoConfigEnv::new();
        env.insert("HOME".into(), home.path().to_string_lossy().into_owned());
        env.insert("OMO_PROFILE".into(), "work".into());

        assert_eq!(
            is_telemetry_switched_off_in_user_config(&env, &StdReadFileSystem),
            expected,
            "{description}"
        );
    }
}

#[test]
fn user_telemetry_switch_falls_back_to_userprofile_when_home_is_absent() {
    let home = tempfile::tempdir().expect("isolated home");
    let directory = home.path().join(".omo");
    std::fs::create_dir(&directory).expect("config directory");
    std::fs::write(
        directory.join("omo.jsonc"),
        r#"{"telemetry":{"enabled":false}}"#,
    )
    .expect("JSONC fixture");
    let mut env = OmoConfigEnv::new();
    env.insert(
        "USERPROFILE".into(),
        home.path().to_string_lossy().into_owned(),
    );

    assert!(is_telemetry_switched_off_in_user_config(
        &env,
        &StdReadFileSystem
    ));
}

#[test]
fn user_telemetry_switch_falls_back_to_userprofile_when_home_is_empty() {
    let home = tempfile::tempdir().expect("isolated home");
    let directory = home.path().join(".omo");
    std::fs::create_dir(&directory).expect("config directory");
    std::fs::write(
        directory.join("omo.jsonc"),
        r#"{"telemetry":{"enabled":false}}"#,
    )
    .expect("JSONC fixture");
    let mut env = OmoConfigEnv::new();
    env.insert("HOME".into(), String::new());
    env.insert(
        "USERPROFILE".into(),
        home.path().to_string_lossy().into_owned(),
    );

    assert!(is_telemetry_switched_off_in_user_config(
        &env,
        &StdReadFileSystem
    ));
}
