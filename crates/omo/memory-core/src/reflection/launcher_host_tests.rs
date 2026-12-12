use super::*;

const HARDWARE_ID: &str = "0123456789abcdef0123456789abcdef";

struct Probe {
    host: String,
    machine: Option<String>,
    fail_if_read: bool,
}

impl LauncherHostProbe for Probe {
    fn hostname(&self) -> String {
        self.host.clone()
    }
    fn machine_id(&self) -> Option<String> {
        assert!(!self.fail_if_read, "the launcher machine id was looked up");
        self.machine.clone()
    }
}

fn probe(host: &str, machine: Option<String>) -> Probe {
    Probe {
        host: host.to_string(),
        machine,
        fail_if_read: false,
    }
}

#[test]
fn same_machine_under_a_new_hostname_is_local() {
    let machine = launcher_machine_hash(HARDWARE_ID);
    let current = probe("Mac-424", Some(machine.clone()));
    assert_eq!(
        launcher_host_ownership("Mac-765", Some(&machine), &current),
        LauncherHostOwnership::Local
    );
}

#[test]
fn another_machine_sharing_the_hostname_is_other_host() {
    let mine = launcher_machine_hash(HARDWARE_ID);
    let theirs = launcher_machine_hash("fedcba9876543210fedcba9876543210");
    let current = probe("MacBook-Pro", Some(mine));
    assert_eq!(
        launcher_host_ownership("MacBook-Pro", Some(&theirs), &current),
        LauncherHostOwnership::OtherHost
    );
}

#[test]
fn legacy_record_falls_back_to_the_hostname_without_reading_the_machine_id() {
    let current = Probe {
        host: "host-a".to_string(),
        machine: None,
        fail_if_read: true,
    };
    assert_eq!(
        launcher_host_ownership("host-a", None, &current),
        LauncherHostOwnership::Local
    );
    assert_eq!(
        launcher_host_ownership("host-b", None, &current),
        LauncherHostOwnership::OtherHost
    );
}

#[test]
fn recorded_id_on_a_platform_with_no_id_is_machine_unknown() {
    let machine = launcher_machine_hash(HARDWARE_ID);
    let current = probe("host-a", None);
    assert_eq!(
        launcher_host_ownership("host-a", Some(&machine), &current),
        LauncherHostOwnership::MachineUnknown
    );
}

#[test]
fn hash_never_carries_the_raw_hardware_id() {
    let machine = launcher_machine_hash(HARDWARE_ID);
    assert_eq!(machine.len(), 64);
    assert!(
        machine
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    );
    assert!(!machine.contains(HARDWARE_ID));
    assert_eq!(launcher_machine_hash(HARDWARE_ID), machine);
}

#[test]
fn reader_retries_until_it_finds_an_id_then_memoizes() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = Arc::new(AtomicUsize::new(0));
    let reads_for_closure = reads.clone();
    let answers: Vec<Option<String>> = vec![None, Some(HARDWARE_ID.to_string())];
    let read = create_launcher_machine_id_reader(move || {
        let index = reads_for_closure.fetch_add(1, Ordering::SeqCst);
        answers.get(index).cloned().flatten()
    });
    assert_eq!(read(), None);
    let machine = launcher_machine_hash(HARDWARE_ID);
    assert_eq!(read(), Some(machine.clone()));
    assert_eq!(read(), Some(machine));
    assert_eq!(reads.load(Ordering::SeqCst), 2);
}
