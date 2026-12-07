use std::process::Command;

#[test]
fn mit_doctor_binary_prints_the_shared_configuration_report() {
    let home = tempfile::tempdir().expect("isolated home");
    let home_text = home.path().to_string_lossy().into_owned();
    let agent_dir = home.path().join("agent");
    let env: maho_config::Env = [
        ("HOME".to_owned(), home_text.clone()),
        ("USERPROFILE".to_owned(), home_text),
        (
            "CODING_AGENT_DIR".to_owned(),
            agent_dir.to_string_lossy().into_owned(),
        ),
    ]
    .into_iter()
    .collect();
    let report = maho_doctor::build_report(home.path(), &env, None);
    let mut command = Command::new(env!("CARGO_BIN_EXE_mhc"));
    command
        .env_clear()
        .envs(&env)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .current_dir(home.path())
        .arg("doctor");
    if cfg!(windows)
        && let Some(system_root) = std::env::var_os("SystemRoot")
    {
        command.env("SystemRoot", system_root);
    }
    let output = command.output().expect("doctor process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "doctor failed: {output:?}");
    for line in report
        .lines
        .iter()
        .take(report.lines.len().saturating_sub(1))
        .filter(|line| !line.is_empty())
    {
        assert!(stdout.contains(line.as_str()), "{stdout}");
    }
}
