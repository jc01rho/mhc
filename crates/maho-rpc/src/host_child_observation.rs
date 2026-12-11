//! One OS observation of a pid: its parent and its start, or why there is none (senpi `observeProcess` in
//! `host-child-identity.ts`, senpi#7925). It is what the supervisor records as its host child's `osStart` at spawn
//! and what `host status` re-reads before it publishes a generation's `host { pid, osStart }`.
//!
//! `os_start` is the platform's own start clock: on Linux field 22 of `/proc/<pid>/stat` (start time in clock ticks
//! since boot) as a decimal string; on macOS the libproc start time this crate records for every process
//! (`host_reservations::read_process_start_time`). Windows has no comparable start clock here and answers `Unknown`.
//!
//! ADAPTATION: senpi reads macOS through `ps -o lstart=`; this crate reads processes in-process through libproc
//! (no `ps` spawn), so its macOS `osStart` is libproc's `<seconds>.<micros>`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessObservation {
    Present {
        ppid: u32,
        os_start: String,
    },
    /// No such pid, or an exited, unreaped (zombie) process.
    Gone,
    /// The read failed, or the platform has no comparable start clock.
    Unknown,
}

/// Parses `/proc/<pid>/stat`: the command name (field 2) may hold spaces and parentheses; fields resume after its last
/// `)`.
pub fn parse_proc_stat(stat: &str) -> ProcessObservation {
    let Some((_, rest)) = stat.rsplit_once(") ") else {
        return ProcessObservation::Unknown;
    };
    let fields: Vec<&str> = rest.split(' ').collect();
    let state = fields.first().copied().unwrap_or_default();
    if state == "Z" || state == "X" {
        return ProcessObservation::Gone;
    }
    let ppid = fields.get(1).and_then(|ppid| ppid.parse::<u32>().ok());
    let ticks = fields
        .get(19)
        .filter(|ticks| !ticks.is_empty() && ticks.bytes().all(|byte| byte.is_ascii_digit()));
    match (ppid, ticks) {
        (Some(ppid), Some(ticks)) => ProcessObservation::Present {
            ppid,
            os_start: (*ticks).to_owned(),
        },
        _ => ProcessObservation::Unknown,
    }
}

/// One bounded, non-blocking observation of `pid`; it spawns nothing.
#[cfg(target_os = "linux")]
pub fn observe_process(pid: u32) -> ProcessObservation {
    match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => parse_proc_stat(&stat),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => ProcessObservation::Gone,
        Err(_) => ProcessObservation::Unknown,
    }
}

/// One bounded, non-blocking observation of `pid`; it spawns nothing.
#[cfg(target_os = "macos")]
pub fn observe_process(pid: u32) -> ProcessObservation {
    /// `SZOMB` in `<sys/proc.h>`: exited and not yet reaped.
    const SZOMB: u32 = 5;
    let Ok(raw) = i32::try_from(pid) else {
        return ProcessObservation::Unknown;
    };
    let Ok(info) = libproc::proc_pid::pidinfo::<libproc::bsd_info::BSDInfo>(raw, 1) else {
        return if crate::host_reservations::process_is_live(pid) {
            ProcessObservation::Unknown
        } else {
            ProcessObservation::Gone
        };
    };
    if info.pbi_status == SZOMB {
        return ProcessObservation::Gone;
    }
    ProcessObservation::Present {
        ppid: info.pbi_ppid,
        os_start: format!("{}.{:06}", info.pbi_start_tvsec, info.pbi_start_tvusec),
    }
}

/// Windows (and any other platform): no comparable start clock here.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn observe_process(_pid: u32) -> ProcessObservation {
    ProcessObservation::Unknown
}

/// The `osStart` of `pid` while one observation proves it is a live child of `parent`, `None` when that cannot be
/// proven now.
pub fn child_os_start(pid: u32, parent: u32) -> Option<String> {
    match observe_process(pid) {
        ProcessObservation::Present { ppid, os_start } if ppid == parent => Some(os_start),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stat(name: &str, state: &str, ppid: &str, ticks: &str) -> String {
        let mut fields = vec![state, ppid];
        fields.extend(std::iter::repeat_n("0", 17));
        fields.push(ticks);
        fields.push("0");
        format!("4242 ({name}) {}", fields.join(" "))
    }

    #[test]
    fn a_proc_stat_names_parent_and_start_and_a_zombie_is_gone() {
        assert_eq!(
            parse_proc_stat(&stat("sen pi) (x", "S", "17", "123456")),
            ProcessObservation::Present {
                ppid: 17,
                os_start: "123456".into()
            }
        );
        assert_eq!(
            parse_proc_stat(&stat("omo", "Z", "17", "123456")),
            ProcessObservation::Gone
        );
        assert_eq!(
            parse_proc_stat(&stat("omo", "S", "17", "12x")),
            ProcessObservation::Unknown
        );
        assert_eq!(parse_proc_stat("garbage"), ProcessObservation::Unknown);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_live_child_is_observed_with_this_process_as_its_parent() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .expect("spawn");
        let pid = child.id();
        let os_start = child_os_start(pid, std::process::id());
        assert!(os_start.is_some());
        assert_eq!(
            child_os_start(pid, std::process::id().wrapping_add(1)),
            None
        );
        child.kill().expect("kill");
        child.wait().expect("reap");
        assert_eq!(observe_process(pid), ProcessObservation::Gone);
    }
}
