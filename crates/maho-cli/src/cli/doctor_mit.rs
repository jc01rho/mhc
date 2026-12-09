pub use maho_doctor::{DoctorReport, available_models, build_report};

const USAGE: &str = "Usage: mhc doctor

Reports the configuration files that were found and loaded, configuration problems, the active
configuration profile and the model the session-start model profile resolves to.";

pub fn run_doctor(args: &[String]) -> Result<i32, String> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return Ok(0);
    }
    if let Some(unknown) = args.first() {
        maho_core::output_guard::maho_write_stderr(&format!(
            "mhc doctor: unknown argument \"{unknown}\"\n{USAGE}\n"
        ));
        return Ok(2);
    }
    let cwd = std::env::current_dir().map_err(|error| error.to_string())?;
    let env = maho_config::process_env();
    let available = available_models()?;
    let report = build_report(&cwd, &env, available.as_deref());
    println!("{}", report.lines.join("\n"));
    Ok(i32::from(report.failed))
}

#[cfg(test)]
mod tests {
    use super::run_doctor;

    #[test]
    fn unknown_arguments_keep_the_cli_usage_exit_code() {
        assert_eq!(run_doctor(&["--unknown".into()]), Ok(2));
    }
}
