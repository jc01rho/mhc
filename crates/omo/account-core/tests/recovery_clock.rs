use account_core::recovery_clock::{
    MAX_SAFE_INTEGER, RecoveryClockReading, parse_linux_clock, read_recovery_clock,
};

const BOOT: &str = "0f3c2a4e-1b2d-4c5e-8f90-123456789abc";

#[test]
fn the_linux_clock_needs_a_boot_uuid_a_numeric_uptime_and_a_safe_wall_time() {
    let parsed = parse_linux_clock(&format!("{BOOT}\n"), "1234.50 9999.00\n", 7).expect("valid");
    assert_eq!(parsed.boot_id, BOOT);
    assert_eq!(parsed.continuous_time_ms, 1_234_500.0);
    assert_eq!(parsed.wall_time_ms, 7);
    assert!(parse_linux_clock("not-a-uuid", "1.0 2.0", 7).is_none());
    assert!(parse_linux_clock(BOOT, "abc", 7).is_none());
    assert!(parse_linux_clock(BOOT, "-5.0 1.0", 7).is_none());
    assert!(parse_linux_clock(BOOT, "NaN 1.0", 7).is_none());
    assert!(parse_linux_clock(BOOT, "inf 1.0", 7).is_none());
    assert!(parse_linux_clock(BOOT, "", 7).is_none());
    assert!(parse_linux_clock(BOOT, "1.0", -1).is_none());
    assert!(parse_linux_clock(BOOT, "1.0", MAX_SAFE_INTEGER + 1).is_none());
    assert!(parse_linux_clock(BOOT, "1.0", MAX_SAFE_INTEGER).is_some());
}

#[test]
fn a_reading_is_valid_only_inside_the_clock_schema() {
    let reading = |wall: i64, continuous: f64, boot: &str| RecoveryClockReading {
        wall_time_ms: wall,
        continuous_time_ms: continuous,
        boot_id: boot.to_string(),
    };
    assert!(reading(0, 0.0, "b").is_valid());
    assert!(!reading(-1, 0.0, "b").is_valid());
    assert!(!reading(0, -0.5, "b").is_valid());
    assert!(!reading(0, f64::INFINITY, "b").is_valid());
    assert!(!reading(0, 0.0, "").is_valid());
}

#[test]
fn the_recovery_clock_reads_proc_on_linux_and_reports_no_proof_elsewhere() {
    let reading = read_recovery_clock();
    if cfg!(target_os = "linux") {
        let reading = reading.expect("linux exposes /proc");
        assert!(reading.is_valid());
        assert_eq!(reading.boot_id.len(), 36);
    } else {
        assert!(reading.is_none());
    }
}
