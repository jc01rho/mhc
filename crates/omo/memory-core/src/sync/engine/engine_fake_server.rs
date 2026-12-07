// Upstream: packages/memory-core/src/sync/engine/fake-server.test-support.ts and fake-crypto.test-support.ts.
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use tokio::sync::oneshot;

use super::super::error::EngineError;
use super::super::ports::{
    AppendRequest, AppendResult, BatchPayload, EntryKind, PayloadItem, PortFuture, PullPage,
    PulledEntry, RefusalCode, SealedBatch, Sealer, SnapshotRef, StreamHandlers, Transport,
    Unsubscribe, Verdict, Verifier,
};
use crate::support::sha256::sha256_hex;

type PullGate = (oneshot::Sender<()>, oneshot::Receiver<()>);

struct ServerEntry {
    batch_id: String,
    digest: String,
    bytes: Vec<u8>,
}

#[derive(Default)]
pub(super) struct FakeServer {
    uploaded: RefCell<Vec<u8>>,
    appended: RefCell<Vec<ServerEntry>>,
    fail_next_append: Cell<bool>,
    fail_pulls: Cell<usize>,
    gate: RefCell<Option<PullGate>>,
    limit_bytes: Cell<Option<usize>>,
    record_bytes: Cell<Option<usize>>,
    oversized_key: RefCell<Option<String>>,
}

impl FakeServer {
    pub(super) fn published(&self) -> Vec<Vec<u8>> {
        self.appended
            .borrow()
            .iter()
            .map(|entry| entry.bytes.clone())
            .collect()
    }

    pub(super) fn fail_next_append(&self) {
        self.fail_next_append.set(true);
    }

    pub(super) fn fail_next_pulls(&self, count: usize) {
        self.fail_pulls.set(count);
    }

    pub(super) fn set_budget(&self, limit: Option<usize>, record: Option<usize>) {
        self.limit_bytes.set(limit);
        self.record_bytes.set(record);
    }

    pub(super) fn hold_key(&self, key: Option<&str>) {
        *self.oversized_key.borrow_mut() = key.map(str::to_string);
    }

    pub(super) fn gate_next_pull(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (started, started_rx) = oneshot::channel();
        let (release_tx, release) = oneshot::channel();
        *self.gate.borrow_mut() = Some((started, release));
        (started_rx, release_tx)
    }
}

impl Transport for FakeServer {
    fn pull(&self, after: u64, limit: usize) -> PortFuture<'_, PullPage> {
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
            let failures = self.fail_pulls.get();
            if failures > 0 {
                self.fail_pulls.set(failures - 1);
                return Err(EngineError::Network);
            }
            let appended = self.appended.borrow();
            let head = u64::try_from(appended.len())
                .map_err(|_| EngineError::Other("test server head overflow".into()))?;
            let mut entries = Vec::new();
            for (index, entry) in appended.iter().enumerate() {
                let seq = u64::try_from(index + 1)
                    .map_err(|_| EngineError::Other("test server sequence overflow".into()))?;
                if seq > after {
                    entries.push(PulledEntry {
                        seq,
                        kind: EntryKind::Batch,
                        batch_id: Some(entry.batch_id.clone()),
                        digest: entry.digest.clone(),
                        object_id: seq.to_string(),
                        author: "device:test".into(),
                    });
                }
            }
            let more = entries.len() > limit;
            entries.truncate(limit);
            Ok(PullPage {
                snapshot: None,
                entries,
                head,
                more,
            })
        })
    }

    fn download<'a>(&'a self, object_id: &'a str) -> PortFuture<'a, Vec<u8>> {
        Box::pin(async move {
            let index = object_id
                .parse::<usize>()
                .ok()
                .and_then(|seq| seq.checked_sub(1))
                .ok_or_else(|| EngineError::Other("invalid test object id".into()))?;
            self.appended
                .borrow()
                .get(index)
                .map(|entry| entry.bytes.clone())
                .ok_or_else(|| EngineError::Other("missing test object".into()))
        })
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
            if let Some(index) = appended
                .iter()
                .position(|entry| entry.batch_id == request.batch_id)
            {
                let seq = u64::try_from(index + 1)
                    .map_err(|_| EngineError::Other("test server sequence overflow".into()))?;
                return Ok(AppendResult::Ok { seq });
            }
            let head = u64::try_from(appended.len())
                .map_err(|_| EngineError::Other("test server head overflow".into()))?;
            if request.base_seq != head {
                return Ok(AppendResult::StaleBase { head });
            }
            let bytes = self.uploaded.borrow().clone();
            if sha256_hex(&bytes) != request.digest {
                return Err(EngineError::Other("test upload digest mismatch".into()));
            }
            appended.push(ServerEntry {
                batch_id: request.batch_id,
                digest: request.digest,
                bytes,
            });
            Ok(AppendResult::Ok { seq: head + 1 })
        })
    }

    fn subscribe(&self, _: StreamHandlers) -> Unsubscribe {
        Box::new(|| {})
    }
}

pub(super) struct FakeCrypto {
    server: Rc<FakeServer>,
}

impl FakeCrypto {
    pub(super) fn new(server: Rc<FakeServer>) -> Self {
        Self { server }
    }
}

impl Verifier for FakeCrypto {
    fn verify_entry<'a>(
        &'a self,
        entry: &'a PulledEntry,
        bytes: &'a [u8],
    ) -> PortFuture<'a, Verdict> {
        Box::pin(async move {
            let items: Vec<(String, Vec<u8>)> = serde_json::from_slice(bytes)?;
            let batch_id = entry
                .batch_id
                .clone()
                .ok_or_else(|| EngineError::Other("test batch id missing".into()))?;
            Ok(Verdict::Ok {
                payload: BatchPayload {
                    items: items
                        .into_iter()
                        .map(|(key, ops)| PayloadItem { key, ops })
                        .collect(),
                },
                batch_id,
            })
        })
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
        if self.server.oversized_key.borrow().as_deref() == Some(key) {
            return usize::MAX;
        }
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
            let items: Vec<(&str, &[u8])> = payload
                .items
                .iter()
                .map(|item| (item.key.as_str(), item.ops.as_slice()))
                .collect();
            let bytes = serde_json::to_vec(&items)?;
            Ok(SealedBatch {
                bytes,
                epoch: 1,
                link: "test-link".into(),
                record_sig: "test-signature".into(),
            })
        })
    }
}
