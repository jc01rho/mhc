// Upstream: packages/memory-core/src/sync/engine/engine-harness.test-support.ts.
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use tokio::sync::oneshot;

use super::super::error::EngineError;
use super::super::open::{DeviceSync, OpenDeviceSyncOptions, SyncSession, open_device_sync};
use super::super::ports::{
    AppendRequest, AppendResult, BatchPayload, PortFuture, PullPage, PulledEntry, RefusalCode,
    SealedBatch, Sealer, SnapshotRef, StreamHandlers, Transport, Unsubscribe, Verdict, Verifier,
};

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type PullGate = (oneshot::Sender<()>, oneshot::Receiver<()>);

#[derive(Default)]
pub(super) struct FakeServer {
    uploaded: RefCell<Vec<u8>>,
    appended: RefCell<Vec<Vec<u8>>>,
    fail_next_append: Cell<bool>,
    gate: RefCell<Option<PullGate>>,
    limit_bytes: Cell<Option<usize>>,
    record_bytes: Cell<Option<usize>>,
}

impl FakeServer {
    pub(super) fn published(&self) -> Vec<Vec<u8>> {
        self.appended.borrow().clone()
    }

    pub(super) fn fail_next_append(&self) {
        self.fail_next_append.set(true);
    }

    pub(super) fn set_budget(&self, limit: Option<usize>, record: Option<usize>) {
        self.limit_bytes.set(limit);
        self.record_bytes.set(record);
    }

    pub(super) fn gate_next_pull(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (started, started_rx) = oneshot::channel();
        let (release_tx, release) = oneshot::channel();
        *self.gate.borrow_mut() = Some((started, release));
        (started_rx, release_tx)
    }
}

impl Transport for FakeServer {
    fn pull(&self, _: u64, _: usize) -> PortFuture<'_, PullPage> {
        let gate = self.gate.borrow_mut().take();
        Box::pin(async move {
            if let Some((started, release)) = gate {
                started
                    .send(())
                    .map_err(|_| EngineError::Other("pull observer dropped".into()))?;
                release
                    .await
                    .map_err(|_| EngineError::Other("pull release dropped".into()))?;
            }
            let head = u64::try_from(self.appended.borrow().len())
                .map_err(|_| EngineError::Other("test server head overflow".into()))?;
            Ok(PullPage {
                snapshot: None,
                entries: Vec::new(),
                head,
                more: false,
            })
        })
    }

    fn download<'a>(&'a self, _: &'a str) -> PortFuture<'a, Vec<u8>> {
        Box::pin(async { Err(EngineError::Network) })
    }

    fn reserve<'a>(&'a self, _: usize, _: &'a str) -> PortFuture<'a, String> {
        Box::pin(async { Ok("upload".into()) })
    }

    fn upload<'a>(&'a self, _: &'a str, bytes: &'a [u8]) -> PortFuture<'a, ()> {
        Box::pin(async move {
            *self.uploaded.borrow_mut() = bytes.to_vec();
            Ok(())
        })
    }

    fn append(&self, request: AppendRequest) -> PortFuture<'_, AppendResult> {
        Box::pin(async move {
            if self.fail_next_append.replace(false) {
                return Err(EngineError::Network);
            }
            let mut appended = self.appended.borrow_mut();
            let head = u64::try_from(appended.len())
                .map_err(|_| EngineError::Other("test server head overflow".into()))?;
            if request.base_seq != head {
                return Ok(AppendResult::StaleBase { head });
            }
            appended.push(self.uploaded.borrow().clone());
            Ok(AppendResult::Ok { seq: head + 1 })
        })
    }

    fn subscribe(&self, _: StreamHandlers) -> Unsubscribe {
        Box::new(|| {})
    }
}

struct FakeCrypto {
    server: Rc<FakeServer>,
}

impl Verifier for FakeCrypto {
    fn verify_entry<'a>(&'a self, _: &'a PulledEntry, _: &'a [u8]) -> PortFuture<'a, Verdict> {
        Box::pin(async { Ok(Verdict::Refused(RefusalCode::Malformed)) })
    }

    fn verify_snapshot<'a>(
        &'a self,
        _: &'a SnapshotRef,
        _: &'a [Vec<u8>],
    ) -> PortFuture<'a, Verdict> {
        Box::pin(async { Ok(Verdict::Refused(RefusalCode::Malformed)) })
    }
}

impl Sealer for FakeCrypto {
    fn limit_bytes(&self) -> usize {
        self.server
            .limit_bytes
            .get()
            .unwrap_or(super::super::batches::MAX_BATCH_BYTES)
    }

    fn record_bytes(&self, key: &str, body_bytes: usize) -> usize {
        self.server
            .record_bytes
            .get()
            .unwrap_or(23usize.saturating_add(key.len()).saturating_add(body_bytes))
    }

    fn seal<'a>(
        &'a self,
        _: &'a str,
        _: u64,
        payload: &'a BatchPayload,
    ) -> PortFuture<'a, SealedBatch> {
        Box::pin(async move {
            let mut bytes = Vec::new();
            for item in &payload.items {
                bytes.extend_from_slice(item.key.as_bytes());
                bytes.push(0);
                bytes.extend_from_slice(&item.ops);
            }
            Ok(SealedBatch {
                bytes,
                epoch: 1,
                link: "test-link".into(),
                record_sig: "test-signature".into(),
            })
        })
    }
}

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
    let crypto = Rc::new(FakeCrypto {
        server: Rc::clone(server),
    });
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
                "commit",
                "--allow-empty",
                "-qm",
                "initial",
            ],
        )?;
        let server = Rc::new(FakeServer::default());
        let device = Rc::new(open(temp.path(), &server)?);
        Ok(Self {
            temp,
            repo,
            server,
            device,
        })
    }

    pub(super) fn write_commit(&self) -> TestResult {
        std::fs::write(self.repo.join("x.md"), "changed\n")?;
        git(&self.repo, &["add", "--", "x.md"])?;
        git(
            &self.repo,
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "commit",
                "-qm",
                "write",
            ],
        )
    }

    pub(super) fn reopen(&self) -> TestResult<DeviceSync> {
        open(self.temp.path(), &self.server)
    }
}
