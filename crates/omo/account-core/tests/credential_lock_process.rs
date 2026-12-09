use std::future::{Future, poll_fn};
use std::io::{BufRead, BufReader, Write};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::task::Poll;
use std::time::Duration;

use account_core::credential_lock::{credential_lock_paths_in, with_credential_lock_in};

const API: &str = "https://accounts.example.com";
const HOME_ENV: &str = "MHC_CREDENTIAL_LOCK_PROCESS_TEST_HOME";
const ROLE_ENV: &str = "MHC_CREDENTIAL_LOCK_PROCESS_TEST_ROLE";
#[cfg(unix)]
const HELPER_ENV: &str = "MHC_CREDENTIAL_LOCK_PROCESS_TEST_HELPER";
const EVENT: &str = "CREDENTIAL_LOCK_EVENT:";

struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        drop(self.0.stdin.take());
        if matches!(self.0.try_wait(), Ok(None))
            && let Err(error) = self.0.kill()
        {
            eprintln!("test child termination failed: {error}");
        }
        if let Err(error) = self.0.wait() {
            eprintln!("test child reap failed: {error}");
        }
    }
}

async fn start_pending<F: Future>(mut future: Pin<&mut F>) {
    poll_fn(|context| match future.as_mut().poll(context) {
        Poll::Pending => Poll::Ready(()),
        Poll::Ready(_) => panic!("contender did not wait for the held file lock"),
    })
    .await;
}

fn event(name: &str) {
    println!("{EVENT}{name}");
    std::io::stdout().flush().expect("flush test event");
}

fn spawn_contender(home: &str, role: &str) -> (Process, Receiver<String>) {
    let child = Command::new(std::env::current_exe().expect("test binary path"))
        .args([
            "--exact",
            "file_lock_serializes_independent_processes",
            "--nocapture",
        ])
        .env(HOME_ENV, home)
        .env(ROLE_ENV, role)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn contender process");
    process_with_events(child)
}

fn process_with_events(mut child: Child) -> (Process, Receiver<String>) {
    let stdout = child.stdout.take().expect("piped child stdout");
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let line = line.expect("read child stdout line");
            if let Some((_, name)) = line.split_once(EVENT)
                && sender.send(name.to_owned()).is_err()
            {
                break;
            }
        }
    });
    (Process(child), receiver)
}

fn expect_event(receiver: &Receiver<String>, expected: &str) {
    assert_eq!(
        receiver
            .recv_timeout(Duration::from_secs(20))
            .expect("child event before timeout"),
        expected
    );
}

fn run_contender(home: &str, role: &str) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
        .expect("contender runtime");
    runtime.block_on(async {
        let sentinel = std::path::Path::new(home).join("active");
        let mut lock = Box::pin(with_credential_lock_in(API, home, role, |_| async {
            let active = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&sentinel)?;
            event("entered");
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            drop(active);
            std::fs::remove_file(&sentinel)?;
            Ok::<_, std::io::Error>(())
        }));
        if role == "waiter" {
            start_pending(lock.as_mut()).await;
            event("waiting");
        }
        lock.await.expect("contender lock section");
        event("finished");
    });
}

#[test]
fn file_lock_serializes_independent_processes() {
    if let Ok(home) = std::env::var(HOME_ENV) {
        run_contender(&home, &std::env::var(ROLE_ENV).unwrap());
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let (mut holder, holder_events) = spawn_contender(home, "holder");
    expect_event(&holder_events, "entered");
    let (mut waiter, waiter_events) = spawn_contender(home, "waiter");
    expect_event(&waiter_events, "waiting");
    holder
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"release\n")
        .unwrap();
    expect_event(&holder_events, "finished");
    expect_event(&waiter_events, "entered");
    waiter
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"release\n")
        .unwrap();
    expect_event(&waiter_events, "finished");
    assert!(holder.0.wait().unwrap().success());
    assert!(waiter.0.wait().unwrap().success());
    assert!(!credential_lock_paths_in(API, home).unwrap().lock.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn helper_handover_and_restore_preserve_the_lock() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let helper = Process(
        Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = helper.0.id();
    let path = credential_lock_paths_in(API, home).unwrap().lock;
    let action_path = path.clone();
    with_credential_lock_in(API, home, "owner", |lease| async move {
        lease.hand_over(pid).unwrap();
        let handed = std::fs::read_to_string(&action_path).unwrap();
        assert_eq!(handed.lines().nth(1).unwrap(), pid.to_string());
        assert_eq!(handed.lines().count(), 5);
        lease.restore().unwrap();
        let restored = std::fs::read_to_string(&action_path).unwrap();
        assert_eq!(
            restored.lines().nth(1).unwrap(),
            std::process::id().to_string()
        );
        Ok::<_, std::io::Error>(())
    })
    .await
    .unwrap();
    assert!(!path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn restore_rejects_a_replaced_record_without_deleting_it() {
    use account_core::credential_lock::{CredentialLockError, LockError};

    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let helper = Process(
        Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = helper.0.id();
    let path = credential_lock_paths_in(API, home).unwrap().lock;
    let action_path = path.clone();
    let result = with_credential_lock_in(API, home, "owner", |lease| async move {
        lease.hand_over(pid).unwrap();
        std::fs::write(&action_path, "replacement").unwrap();
        assert!(matches!(lease.restore(), Err(LockError::LeaseLost)));
        Ok::<_, std::io::Error>(())
    })
    .await;
    assert!(matches!(
        result,
        Err(CredentialLockError::Lock(LockError::LeaseLost))
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "replacement");
}

#[cfg(unix)]
#[tokio::test]
async fn release_while_handed_over_leaves_the_helper_holding_the_lock() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let helper = Process(
        Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = helper.0.id();
    let path = credential_lock_paths_in(API, home).unwrap().lock;
    with_credential_lock_in(API, home, "owner", |lease| async move {
        lease.hand_over(pid)?;
        Ok::<_, account_core::credential_lock::LockError>(())
    })
    .await
    .unwrap();
    let held = std::fs::read_to_string(&path).unwrap();
    assert_eq!(held.lines().nth(1).unwrap(), pid.to_string());
    drop(helper);
    with_credential_lock_in(API, home, "next", |_| async { Ok::<_, std::io::Error>(()) })
        .await
        .unwrap();
    assert!(!path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn hand_over_refuses_while_the_owner_record_guard_is_held() {
    use account_core::credential_lock::LockError;
    use sha2::{Digest, Sha256};

    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let helper = Process(
        Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let pid = helper.0.id();
    let path = credential_lock_paths_in(API, home).unwrap().lock;
    let action_path = path.clone();
    with_credential_lock_in(API, home, "owner", |lease| async move {
        let owner = std::fs::read_to_string(&action_path).unwrap();
        let digest = format!("{:x}", Sha256::digest(owner.as_bytes()));
        let mut guard = action_path.clone().into_os_string();
        guard.push(format!(".reclaim-{}", &digest[..16]));
        std::fs::write(
            &guard,
            format!("reaper test\n{pid}\n1\nforeign-instance\nunavailable\n"),
        )
        .unwrap();
        assert!(matches!(lease.hand_over(pid), Err(LockError::LeaseLost)));
        assert_eq!(std::fs::read_to_string(&action_path).unwrap(), owner);
        std::fs::remove_file(&guard).unwrap();
        Ok::<_, std::io::Error>(())
    })
    .await
    .unwrap();
    assert!(!path.exists());
}

#[cfg(unix)]
#[test]
fn helper_lease_survives_owner_process_exit() {
    if let Ok(home) = std::env::var(HOME_ENV) {
        let pid = std::env::var(HELPER_ENV).unwrap().parse::<u32>().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            with_credential_lock_in(API, &home, "owner", |lease| async move {
                lease.hand_over(pid)?;
                event("handed");
                let mut line = String::new();
                std::io::stdin().read_line(&mut line)?;
                Ok::<_, account_core::credential_lock::LockError>(())
            })
            .await
            .unwrap();
        });
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let helper = Process(
        Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let owner = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "helper_lease_survives_owner_process_exit",
            "--nocapture",
        ])
        .env(HOME_ENV, home)
        .env(HELPER_ENV, helper.0.id().to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let (mut owner, owner_events) = process_with_events(owner);
    expect_event(&owner_events, "handed");
    owner.0.kill().unwrap();
    owner.0.wait().unwrap();
    let (mut waiter, waiter_events) = spawn_contender(home, "waiter");
    expect_event(&waiter_events, "waiting");
    drop(helper);
    expect_event(&waiter_events, "entered");
    waiter
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"release\n")
        .unwrap();
    expect_event(&waiter_events, "finished");
    assert!(waiter.0.wait().unwrap().success());
    assert!(!credential_lock_paths_in(API, home).unwrap().lock.exists());
}

#[cfg(unix)]
#[test]
fn old_five_line_record_keeps_a_live_helper_exclusive() {
    let home = tempfile::tempdir().unwrap();
    let home = home.path().to_str().unwrap();
    let helper = Process(
        Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let paths = credential_lock_paths_in(API, home).unwrap();
    std::fs::create_dir_all(&paths.directory).unwrap();
    std::fs::write(
        &paths.lock,
        format!(
            "helper test\n{}\n1\nforeign-instance\nunavailable\n",
            helper.0.id()
        ),
    )
    .unwrap();
    filetime::set_file_mtime(&paths.lock, filetime::FileTime::from_unix_time(1, 0)).unwrap();
    let (mut waiter, waiter_events) = spawn_contender(home, "waiter");
    expect_event(&waiter_events, "waiting");
    drop(helper);
    expect_event(&waiter_events, "entered");
    waiter
        .0
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"release\n")
        .unwrap();
    expect_event(&waiter_events, "finished");
    assert!(waiter.0.wait().unwrap().success());
    assert!(!paths.lock.exists());
}
