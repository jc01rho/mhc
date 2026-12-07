// Upstream: packages/memory-core/src/sync/engine/engine-harness.test-support.ts.
use std::path::{Path, PathBuf};
use std::rc::Rc;

use super::super::open::{DeviceSync, OpenDeviceSyncOptions, SyncSession, open_device_sync};
use super::fake_server::{FakeCrypto, FakeServer};

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn git(repo: &Path, args: &[&str]) -> TestResult {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(repo)
        .output()?;
    if !output.status.success() {
        return Err(format!("git failed: {}", String::from_utf8_lossy(&output.stderr)).into());
    }
    Ok(())
}

fn open(root: &Path, server: &Rc<FakeServer>) -> TestResult<DeviceSync> {
    let crypto = Rc::new(FakeCrypto::new(Rc::clone(server)));
    let options = OpenDeviceSyncOptions {
        on_status_change: None,
        repo_dir: root.join("repo"),
        state_dir: root.join("state"),
        locks_dir: root.join("locks"),
        session: SyncSession {
            transport: server.clone(),
            verifier: crypto.clone(),
            sealer: crypto,
            freeze: None,
        },
        machine_id: Some("test-machine".into()),
        log: None,
    };
    let device = open_device_sync(options)?.ok_or("device lease unavailable")?;
    Ok(device)
}

pub(super) struct Fixture {
    temp: tempfile::TempDir,
    repo: PathBuf,
    pub(super) server: Rc<FakeServer>,
    pub(super) device: Rc<DeviceSync>,
}

impl Fixture {
    pub(super) fn new() -> TestResult<Self> {
        Self::with_server(Rc::new(FakeServer::default()))
    }

    fn with_server(server: Rc<FakeServer>) -> TestResult<Self> {
        let temp = tempfile::tempdir()?;
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(&repo)?;
        git(&repo, &["init", "-q"])?;
        git(
            &repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "--allow-empty",
                "-qm",
                "initial",
            ],
        )?;
        let device = Rc::new(open(temp.path(), &server)?);
        Ok(Self {
            temp,
            repo,
            server,
            device,
        })
    }

    pub(super) fn write_commit(&self) -> TestResult {
        self.write_named_commit("x.md", "changed\n")
    }

    pub(super) fn write_named_commit(&self, key: &str, text: &str) -> TestResult {
        std::fs::write(self.repo.join(key), text)?;
        git(&self.repo, &["add", "--", key])?;
        git(
            &self.repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "write",
            ],
        )
    }

    pub(super) fn read(&self, key: &str) -> TestResult<String> {
        Ok(std::fs::read_to_string(self.repo.join(key))?)
    }

    pub(super) fn reopen(&self) -> TestResult<DeviceSync> {
        open(self.temp.path(), &self.server)
    }

    pub(super) fn peer(&self) -> TestResult<Self> {
        Self::with_server(Rc::clone(&self.server))
    }
}
