use account_core::recovery_clock::{
    DarwinClockSample, MAX_SAFE_INTEGER, RecoveryClockReading, WindowsClockSample,
    parse_darwin_clock, parse_linux_clock, parse_windows_clock, read_recovery_clock,
};

const BOOT: &str = "0f3c2a4e-1b2d-4c5e-8f90-123456789abc";
const WALL: i64 = 7;
const GUID: [u8; 16] = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];
const GUID_HEX: &str = "00112233445566778899aabbccddeeff";
const STATUS_ACCESS_DENIED: i32 = 0xC000_0022_u32 as i32;
// NT_SUCCESS(STATUS_PENDING) holds, yet upstream accepts nothing but STATUS_SUCCESS.
const STATUS_PENDING: i32 = 0x103;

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

fn padded(text: &[u8]) -> Vec<u8> {
    let mut buffer = text.to_vec();
    buffer.resize(128, 0);
    buffer
}

fn darwin() -> DarwinClockSample {
    DarwinClockSample {
        timebase_status: 0,
        timebase_numer: 125,
        timebase_denom: 3,
        boot_session_status: 0,
        boot_session: padded(BOOT.as_bytes()),
        continuous_ticks: 72_000_000,
    }
}

#[test]
fn the_macos_clock_scales_mach_ticks_by_the_timebase_and_keeps_the_boot_session_text() {
    let reading = parse_darwin_clock(&darwin(), WALL).expect("valid");
    assert_eq!(reading.boot_id, BOOT);
    assert_eq!(reading.continuous_time_ms, 3_000.0);
    assert_eq!(reading.wall_time_ms, WALL);

    let intel = DarwinClockSample {
        timebase_numer: 1,
        timebase_denom: 1,
        continuous_ticks: 1_500_000,
        ..darwin()
    };
    let reading = parse_darwin_clock(&intel, WALL).expect("valid");
    assert_eq!(reading.continuous_time_ms, 1.5);

    let first_tick = DarwinClockSample {
        continuous_ticks: 0,
        ..darwin()
    };
    let reading = parse_darwin_clock(&first_tick, WALL).expect("valid");
    assert_eq!(reading.continuous_time_ms, 0.0);

    let longest_uptime = DarwinClockSample {
        continuous_ticks: u64::MAX,
        ..darwin()
    };
    let reading = parse_darwin_clock(&longest_uptime, WALL).expect("valid");
    assert!(reading.continuous_time_ms.is_finite());
}

#[test]
fn the_macos_boot_session_is_the_text_before_the_first_nul() {
    let stale_tail = DarwinClockSample {
        boot_session: padded(format!("{BOOT}\0stale").as_bytes()),
        ..darwin()
    };
    let reading = parse_darwin_clock(&stale_tail, WALL).expect("valid");
    assert_eq!(reading.boot_id, BOOT);

    let unterminated = DarwinClockSample {
        boot_session: BOOT.as_bytes().to_vec(),
        ..darwin()
    };
    let reading = parse_darwin_clock(&unterminated, WALL).expect("valid");
    assert_eq!(reading.boot_id, BOOT);

    let upper = BOOT.to_uppercase();
    let uppercase = DarwinClockSample {
        boot_session: padded(upper.as_bytes()),
        ..darwin()
    };
    let reading = parse_darwin_clock(&uppercase, WALL).expect("valid");
    assert_eq!(reading.boot_id, upper);
}

#[test]
fn a_macos_clock_with_a_failed_call_or_an_unusable_answer_is_none() {
    let unusable = [
        DarwinClockSample {
            timebase_status: 1,
            ..darwin()
        },
        DarwinClockSample {
            boot_session_status: -1,
            ..darwin()
        },
        DarwinClockSample {
            timebase_numer: 0,
            ..darwin()
        },
        DarwinClockSample {
            timebase_denom: 0,
            ..darwin()
        },
        DarwinClockSample {
            boot_session: Vec::new(),
            ..darwin()
        },
        DarwinClockSample {
            boot_session: padded(b""),
            ..darwin()
        },
        DarwinClockSample {
            boot_session: padded(b"not-a-uuid"),
            ..darwin()
        },
        DarwinClockSample {
            boot_session: padded(&BOOT.as_bytes()[1..]),
            ..darwin()
        },
        DarwinClockSample {
            boot_session: padded(format!("{BOOT}0").as_bytes()),
            ..darwin()
        },
        DarwinClockSample {
            boot_session: padded(format!(" {BOOT}").as_bytes()),
            ..darwin()
        },
        DarwinClockSample {
            boot_session: padded(BOOT.replace('c', "g").as_bytes()),
            ..darwin()
        },
        DarwinClockSample {
            boot_session: vec![0xff; 36],
            ..darwin()
        },
    ];
    for sample in &unusable {
        assert!(parse_darwin_clock(sample, WALL).is_none(), "{sample:?}");
    }
    assert!(parse_darwin_clock(&darwin(), -1).is_none());
    assert!(parse_darwin_clock(&darwin(), MAX_SAFE_INTEGER + 1).is_none());
    assert!(parse_darwin_clock(&darwin(), MAX_SAFE_INTEGER).is_some());
}

fn windows_with(guid: [u8; 16]) -> WindowsClockSample {
    let mut boot_environment = [0_u8; 32];
    boot_environment[..16].copy_from_slice(&guid);
    boot_environment[16] = 2;
    WindowsClockSample {
        status: 0,
        returned: 32,
        boot_environment,
        tick_count_ms: 3_600_000,
    }
}

#[test]
fn the_windows_clock_reads_the_boot_guid_as_hex_and_the_tick_count() {
    let reading = parse_windows_clock(&windows_with(GUID), WALL).expect("valid");
    assert_eq!(reading.boot_id, GUID_HEX);
    // The schema demands only a nonempty boot id, so the 32-character Windows GUID shape and the
    // 36-character Linux/macOS UUID shape both survive it; a 36-character rule here would make
    // every Windows reading `None`.
    assert_eq!(reading.boot_id.len(), 32);
    assert_ne!(reading.boot_id.len(), BOOT.len());
    assert_eq!(reading.continuous_time_ms, 3_600_000.0);
    assert_eq!(reading.wall_time_ms, WALL);

    let just_the_guid = WindowsClockSample {
        returned: 16,
        ..windows_with(GUID)
    };
    assert!(parse_windows_clock(&just_the_guid, WALL).is_some());

    let mut last_byte_only = [0_u8; 16];
    last_byte_only[15] = 1;
    let reading = parse_windows_clock(&windows_with(last_byte_only), WALL).expect("valid");
    assert_eq!(reading.boot_id, "00000000000000000000000000000001");
}

#[test]
fn a_windows_clock_with_a_failed_query_or_an_unusable_guid_is_none() {
    let unusable = [
        WindowsClockSample {
            status: STATUS_ACCESS_DENIED,
            ..windows_with(GUID)
        },
        WindowsClockSample {
            status: STATUS_PENDING,
            ..windows_with(GUID)
        },
        WindowsClockSample {
            returned: 15,
            ..windows_with(GUID)
        },
        WindowsClockSample {
            returned: 0,
            ..windows_with(GUID)
        },
        windows_with([0; 16]),
    ];
    for sample in &unusable {
        assert!(parse_windows_clock(sample, WALL).is_none(), "{sample:?}");
    }
    assert!(parse_windows_clock(&windows_with(GUID), -1).is_none());
    assert!(parse_windows_clock(&windows_with(GUID), MAX_SAFE_INTEGER + 1).is_none());
    assert!(parse_windows_clock(&windows_with(GUID), MAX_SAFE_INTEGER).is_some());
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
fn assert_two_reads_agree(boot_id_len: usize) {
    let first = read_recovery_clock().expect("this platform has a recovery clock reader");
    let second = read_recovery_clock().expect("this platform has a recovery clock reader");
    assert!(first.is_valid() && second.is_valid());
    assert_eq!(first.boot_id.len(), boot_id_len);
    assert_eq!(first.boot_id, second.boot_id);
    assert!(second.continuous_time_ms >= first.continuous_time_ms);
}

#[test]
#[cfg(target_os = "linux")]
fn the_linux_recovery_clock_reads_proc() {
    assert_two_reads_agree(36);
}

#[test]
#[cfg(target_os = "macos")]
fn the_macos_recovery_clock_reads_the_mach_clock_and_the_boot_session() {
    assert_two_reads_agree(36);
}

#[test]
#[cfg(windows)]
fn the_windows_recovery_clock_reads_the_tick_count_and_the_boot_environment() {
    assert_two_reads_agree(32);
    let reading = read_recovery_clock().expect("windows exposes the boot environment");
    assert!(
        reading
            .boot_id
            .chars()
            .all(|c| matches!(c, '0'..='9' | 'a'..='f'))
    );
}

#[test]
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn a_platform_without_a_reader_reports_no_proof() {
    assert!(read_recovery_clock().is_none());
}
