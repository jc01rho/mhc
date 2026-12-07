//! Port of omo-cpa `src/catalog.ts`. Shared catalog cache.
//!
//! Two providers are registered (primary and last-resort) and each owns a refresh, while `/cpa` can
//! ask for the catalog too. Every uncached call fans out to four list endpoints, so this layer keeps
//! one refresh round from producing eight or more list requests:
//!  - serve a result younger than the TTL without touching the network
//!  - collapse concurrent callers onto one in-flight request
//!  - keep the last merged list on disk, so a restart does not repeat the fan-out
//!
//! Only a successful fetch is cached; a failure stays retryable.

use crate::endpoint::{CatalogFetchOk, CatalogFetchResult, CatalogIssue, fetch_catalog};
use crate::tier_types::CatalogModel;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A model list does not churn minute to minute.
pub const DEFAULT_TTL_MS: i64 = 5 * 60 * 1000;

/// How long a restarted process may reuse the list the last one fetched.
///
/// The in-process TTL above only covers one process. A fresh `mhc` starts with an empty cache, so
/// without this every start repeats the four-endpoint fan-out. `/cpa refresh` forces a fetch either
/// way.
pub const DEFAULT_SNAPSHOT_TTL_MS: i64 = 6 * 60 * 60 * 1000;

pub const CATALOG_TIMEOUT_MS: u64 = 15_000;

/// Bumped when the snapshot layout changes; an older file is ignored instead of migrated. The build
/// that wrote the file is checked separately, so a layout change only needs this bump.
const SNAPSHOT_VERSION: u32 = 1;

/// A larger file is damage, not a model list.
const SNAPSHOT_LIMIT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone)]
struct CacheEntry {
    result: CatalogFetchOk,
    /// When the server answered; a snapshot hit keeps the age of the file it came from.
    fetched_at: i64,
    /// When this process learned the entry; the in-process TTL counts from here.
    remembered_at: i64,
    /// When this process stops trusting the entry.
    fresh_until: i64,
}

#[derive(Default)]
struct Shared {
    cached: Option<(String, CacheEntry)>,
    /// Where the last good list is kept across processes.
    snapshot: Option<CatalogSnapshot>,
    /// Bumped by `clear`, so a fetch already in flight cannot write the file just deleted.
    generation: u64,
    /// Serializes the file delete in `clear` against the rename in `publish_staged`. Shared, so a
    /// guard held across the file operation does not pin the state lock.
    file_lock: Arc<Mutex<()>>,
    /// `fetched_at_ms` of the newest list this process published, so a late write cannot overwrite a
    /// newer one.
    last_written_at: i64,
}

/// The merged catalog as it was last fetched, kept beside the model store.
#[derive(Clone, Debug)]
struct CatalogSnapshot {
    path: PathBuf,
    ttl_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct SnapshotFile {
    version: u32,
    /// The build that wrote the file; a list merged by another binary is not reused.
    writer: String,
    /// Inference root the list came from.
    root: String,
    /// Random per file, so the digest in this file only matches answers built with this salt.
    #[serde(default)]
    salt: String,
    /// Digest of the credential; the credential itself is never written.
    key_fingerprint: String,
    fetched_at_ms: i64,
    /// What the server listed, before this connection carried any known id forward.
    models: Vec<CatalogModel>,
    /// Parse warnings the original fetch reported, so a restart still shows them.
    #[serde(default)]
    issues: Vec<CatalogIssue>,
}

/// What a snapshot offered, with the age it carries so the in-process cache reports it honestly.
struct SnapshotHit {
    result: CatalogFetchOk,
    fetched_at_ms: i64,
    /// The file stops being trustworthy here; the in-process TTL may cut it shorter.
    fresh_until_ms: i64,
}

impl CatalogSnapshot {
    fn new(path: impl Into<PathBuf>, ttl_ms: i64) -> Self {
        Self {
            path: path.into(),
            ttl_ms,
        }
    }

    /// The stored list, when it belongs to this root and credential and is still inside the window.
    fn read(&self, root: &str, api_key: &str, now_ms: i64) -> Option<SnapshotHit> {
        if std::fs::metadata(&self.path).ok()?.len() > SNAPSHOT_LIMIT_BYTES {
            return None;
        }
        let text = std::fs::read_to_string(&self.path).ok()?;
        let file: SnapshotFile = serde_json::from_str(&text).ok()?;
        if file.version != SNAPSHOT_VERSION
            || file.writer != writer_version()
            || file.root != root
            || file.salt.is_empty()
            || file.key_fingerprint != key_fingerprint(&file.salt, api_key)
        {
            return None;
        }
        let age = now_ms.checked_sub(file.fetched_at_ms)?;
        // A clock that moved backwards must not extend the window.
        if age < 0 || age >= self.ttl_ms || file.models.is_empty() {
            return None;
        }
        Some(SnapshotHit {
            result: CatalogFetchOk {
                models: file.models,
                issues: file.issues,
                failures: BTreeMap::new(),
                retained_ids: Vec::new(),
            },
            fetched_at_ms: file.fetched_at_ms,
            fresh_until_ms: file.fetched_at_ms.saturating_add(self.ttl_ms),
        })
    }

    /// Best effort: a failed write costs one more fan-out, never a broken session.
    ///
    /// A round where an endpoint failed is never written: one list timing out would otherwise be
    /// presented as the catalog for the whole snapshot window.
    #[cfg(test)]
    fn write(&self, root: &str, api_key: &str, now_ms: i64, result: &CatalogFetchOk) {
        if let Some(temp) = self.stage(root, api_key, now_ms, result) {
            self.commit(&temp);
        }
    }

    /// Serialize the list into a private temp file; nothing is visible to another process until
    /// `commit` moves it into place.
    fn stage(
        &self,
        root: &str,
        api_key: &str,
        now_ms: i64,
        result: &CatalogFetchOk,
    ) -> Option<PathBuf> {
        if !result.failures.is_empty() {
            return None;
        }
        let salt = uuid::Uuid::new_v4().simple().to_string();
        let file = SnapshotFile {
            version: SNAPSHOT_VERSION,
            writer: writer_version().to_owned(),
            root: root.to_owned(),
            key_fingerprint: key_fingerprint(&salt, api_key),
            salt,
            fetched_at_ms: now_ms,
            models: result.models.clone(),
            issues: result.issues.clone(),
        };
        let text = serde_json::to_string(&file).ok()?;
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Several `mhc` processes share this file: write a private temp file and rename it into
        // place, so a concurrent reader sees either the previous list or the whole new one.
        let temp = temp_path(&self.path);
        if write_private(&temp, &text).is_err() {
            let _ = std::fs::remove_file(&temp);
            return None;
        }
        Some(temp)
    }

    fn commit(&self, temp: &Path) {
        if std::fs::rename(temp, &self.path).is_err() {
            let _ = std::fs::remove_file(temp);
        }
    }

    fn remove(&self) {
        let _ = std::fs::remove_file(&self.path);
    }

    /// `read` off the async worker: parsing the list is blocking work.
    async fn read_async(&self, root: &str, api_key: &str, now_ms: i64) -> Option<SnapshotHit> {
        let snapshot = self.clone();
        let root = root.to_owned();
        let api_key = api_key.to_owned();
        tokio::task::spawn_blocking(move || snapshot.read(&root, &api_key, now_ms))
            .await
            .ok()
            .flatten()
    }
}

/// The snapshot holds a credential digest and a list of what this account may use, so it is written
/// owner-only even where the credential file itself is wider.
#[cfg(unix)]
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

#[cfg(not(unix))]
fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    std::fs::write(path, text)
}

/// A temp name no other writer can pick: the pid separates processes and the counter separates
/// `CatalogCache` instances inside one process.
fn temp_path(path: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}.{sequence}.tmp", std::process::id()));
    path.with_file_name(name)
}

/// The build that wrote a snapshot; a list merged by another binary is not reused, because merge and
/// parse rules may have changed between builds.
fn writer_version() -> &'static str {
    option_env!("MHC_BUILD_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// Digest of the credential, used only to tell accounts apart.
///
/// The list a credential may see is part of the cache key, but the credential is not: a cache file
/// must never carry a usable secret, and a digest is enough to answer "same credential?". The salt is
/// random per file, so a snapshot cannot be compared against a table precomputed for another one. A
/// short, user-chosen key is still guessable offline from its own file, so the cache directory stays
/// private; the digest only has to be stable across processes.
fn key_fingerprint(salt: &str, api_key: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt.as_bytes());
    hasher.update(b"\0");
    hasher.update(api_key.as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Process-wide catalog cache keyed by `root\0apiKey`, with an optional on-disk fallback.
#[derive(Clone, Default)]
pub struct CatalogCache {
    shared: Arc<Mutex<Shared>>,
    /// Serializes network fetches so concurrent callers join one fan-out.
    inflight: Arc<tokio::sync::Mutex<()>>,
}

impl CatalogCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Reuse `path` across processes, ignoring a list older than `ttl_ms`.
    pub fn with_snapshot(path: impl Into<PathBuf>, ttl_ms: i64) -> Self {
        let cache = Self::new();
        cache.set_snapshot(path, ttl_ms);
        cache
    }

    /// Attach the on-disk fallback to this cache.
    ///
    /// The path lives in the shared state, so a handle cloned before it was attached reads, writes and
    /// deletes the same snapshot.
    pub fn set_snapshot(&self, path: impl Into<PathBuf>, ttl_ms: i64) {
        let snapshot = CatalogSnapshot::new(path, ttl_ms);
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot = Some(snapshot);
    }

    /// Age of the cached catalog in ms, or `None` when nothing is cached.
    pub fn cached_age(&self, now_ms: i64) -> Option<i64> {
        let shared = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shared
            .cached
            .as_ref()
            .map(|(_, entry)| now_ms - entry.fetched_at)
    }

    /// Drop the cached catalog and the snapshot. Used by an explicit refresh.
    pub fn clear(&self) {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shared.cached = None;
        // A fetch already in flight must not write the file this call deletes.
        shared.generation = shared.generation.wrapping_add(1);
        let snapshot = shared.snapshot.clone();
        // The delete and a staged rename serialize on the file lock, in this order everywhere.
        let file = shared.file_lock.clone();
        let _file = file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        drop(shared);
        if let Some(snapshot) = snapshot {
            snapshot.remove();
        }
    }

    /// Fetch the merged catalog, reusing a recent result.
    ///
    /// In-process results come first, then the snapshot the previous process left behind. A failure
    /// stays uncached so the next caller can retry immediately. A list omission is not evidence that
    /// inference stopped working, so known ids survive for this connection; fresh records still
    /// replace their previous metadata. The snapshot keeps the list the server returned, before that
    /// carry, so an id the server dropped does not travel to the next process.
    pub async fn get(
        &self,
        client: &reqwest::Client,
        root: &str,
        api_key: &str,
        force: bool,
        now_ms: i64,
        ttl_ms: i64,
    ) -> CatalogFetchResult {
        let key = cache_key(root, api_key);
        if !force && let Some(hit) = self.memory_hit(&key, now_ms, ttl_ms) {
            return CatalogFetchResult::Ok(hit);
        }

        let guard = self.inflight.lock().await;
        let generation = self.generation();
        // Another caller may have completed the fetch while this one waited.
        if !force {
            if let Some(hit) = self.memory_hit(&key, now_ms, ttl_ms) {
                return CatalogFetchResult::Ok(hit);
            }
            // The snapshot answers only while this process has not loaded this key. Once it has, a
            // lapsed entry goes back to the network, so the in-process TTL keeps its meaning and
            // this connection's carried ids are not replaced by the pre-carry list on disk.
            let from_snapshot = if self.snapshot_may_answer(&key) {
                self.snapshot_hit(root, api_key, now_ms).await
            } else {
                None
            };
            if let Some(stored) = from_snapshot {
                let fresh_until = stored.fresh_until_ms.min(now_ms.saturating_add(ttl_ms));
                self.remember(
                    &key,
                    &stored.result,
                    stored.fetched_at_ms,
                    now_ms,
                    fresh_until,
                );
                return CatalogFetchResult::Ok(stored.result);
            }
        }

        let fetched = fetch_catalog(client, root, api_key, CATALOG_TIMEOUT_MS).await;
        let CatalogFetchResult::Ok(mut result) = fetched else {
            return fetched;
        };

        let listed_now = if result.failures.is_empty() {
            Some(result.clone())
        } else {
            None
        };

        let listed: BTreeSet<&str> = result
            .models
            .iter()
            .map(|model| model.id.as_str())
            .collect();
        let mut carried = Vec::new();
        for model in self.previous_models(&key) {
            if !listed.contains(model.id.as_str()) {
                carried.push(model);
            }
        }
        result.retained_ids = carried.iter().map(|model| model.id.clone()).collect();
        result.models.extend(carried);

        self.remember(&key, &result, now_ms, now_ms, now_ms.saturating_add(ttl_ms));
        // The write serializes the whole list, so it happens off the fan-out lock and off the async
        // worker: a second caller must not wait behind the disk for an answer memory already holds.
        drop(guard);
        if let Some(listed_now) = listed_now {
            self.store_snapshot(root, api_key, now_ms, listed_now, generation)
                .await;
        }
        CatalogFetchResult::Ok(result)
    }

    /// Stage the list, then publish it only if no refresh cleared the cache meanwhile.
    async fn store_snapshot(
        &self,
        root: &str,
        api_key: &str,
        now_ms: i64,
        result: CatalogFetchOk,
        generation: u64,
    ) {
        let Some(snapshot) = self.snapshot() else {
            return;
        };
        let cache = self.clone();
        let root = root.to_owned();
        let api_key = api_key.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            let Some(temp) = snapshot.stage(&root, &api_key, now_ms, &result) else {
                return;
            };
            cache.publish_staged(&snapshot, &temp, now_ms, generation);
        })
        .await;
    }

    /// Publish a staged list under the file lock, so a `clear` cannot interleave, and skip a list
    /// older than the one this process already published.
    fn publish_staged(
        &self,
        snapshot: &CatalogSnapshot,
        temp: &Path,
        now_ms: i64,
        generation: u64,
    ) {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let file = shared.file_lock.clone();
        let _file = file
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shared.generation != generation || now_ms < shared.last_written_at {
            let _ = std::fs::remove_file(temp);
            return;
        }
        snapshot.commit(temp);
        shared.last_written_at = now_ms;
    }

    fn snapshot(&self) -> Option<CatalogSnapshot> {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .snapshot
            .clone()
    }

    fn generation(&self) -> u64 {
        self.shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .generation
    }

    /// Whether the snapshot may answer: this process has not loaded this key, or the single memory
    /// slot has moved to another server.
    fn snapshot_may_answer(&self, key: &str) -> bool {
        let shared = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shared
            .cached
            .as_ref()
            .is_none_or(|(cached_key, _)| *cached_key != key)
    }

    fn memory_hit(&self, key: &str, now_ms: i64, ttl_ms: i64) -> Option<CatalogFetchOk> {
        let shared = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (cached_key, entry) = shared.cached.as_ref()?;
        let age = now_ms.checked_sub(entry.remembered_at)?;
        (*cached_key == key && age < ttl_ms && now_ms < entry.fresh_until)
            .then(|| entry.result.clone())
    }

    async fn snapshot_hit(&self, root: &str, api_key: &str, now_ms: i64) -> Option<SnapshotHit> {
        self.snapshot()?.read_async(root, api_key, now_ms).await
    }

    fn remember(
        &self,
        key: &str,
        result: &CatalogFetchOk,
        fetched_at: i64,
        remembered_at: i64,
        fresh_until: i64,
    ) {
        let mut shared = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shared.cached = Some((
            key.to_owned(),
            CacheEntry {
                result: result.clone(),
                fetched_at,
                remembered_at,
                fresh_until,
            },
        ));
    }

    fn previous_models(&self, key: &str) -> Vec<CatalogModel> {
        let shared = self
            .shared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match &shared.cached {
            Some((cached_key, entry)) if cached_key == key => entry.result.models.clone(),
            _ => Vec::new(),
        }
    }
}

/// Distinct servers and credentials must never share a cached catalog.
fn cache_key(root: &str, api_key: &str) -> String {
    format!("{root}\u{0}{api_key}")
}

/// `OMO_CPA_CATALOG_TTL_MS`, falling back to the module default.
pub fn ttl_from_env() -> i64 {
    ms_from_env("OMO_CPA_CATALOG_TTL_MS", DEFAULT_TTL_MS)
}

/// `OMO_CPA_CATALOG_SNAPSHOT_TTL_MS`, falling back to the module default.
pub fn snapshot_ttl_from_env() -> i64 {
    ms_from_env("OMO_CPA_CATALOG_SNAPSHOT_TTL_MS", DEFAULT_SNAPSHOT_TTL_MS)
}

fn ms_from_env(name: &str, fallback: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.parse::<f64>().ok())
        .filter(|value| value.is_finite() && *value >= 0.0)
        .map_or(fallback, |value| value as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::endpoint::{CatalogIssueKind, CatalogListEndpoint};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Nothing listens on port 1, so any test that returns `Ok` here proved it skipped the network.
    const UNREACHABLE_ROOT: &str = "http://127.0.0.1:1";

    /// A four-endpoint CPA stand-in that counts the list requests it serves.
    struct FakeCpa {
        root: String,
        hits: Arc<AtomicUsize>,
    }

    fn fake_cpa() -> FakeCpa {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let root = format!("http://{}", listener.local_addr().expect("local address"));
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&hits);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { break };
                let mut request = Vec::new();
                let mut buffer = [0_u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&buffer[..read]),
                    }
                }
                counter.fetch_add(1, Ordering::SeqCst);
                let request = String::from_utf8_lossy(&request).into_owned();
                let body = if request.contains("/v1beta/models") {
                    r#"{"models":[{"name":"models/gemini-x"}]}"#
                } else if request.contains("client_version=cpa") {
                    r#"{"models":[{"slug":"gpt-x","max_tokens":4096}]}"#
                } else {
                    r#"{"data":[{"id":"gpt-x"},{"id":"gemini-x"}]}"#
                };
                let response = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });
        FakeCpa { root, hits }
    }

    fn found() -> CatalogFetchOk {
        CatalogFetchOk {
            models: vec![CatalogModel::new("m")],
            issues: Vec::new(),
            failures: BTreeMap::new(),
            retained_ids: Vec::new(),
        }
    }

    fn seeded(path: &Path, root: &str, api_key: &str, fetched_at_ms: i64) {
        CatalogSnapshot::new(path, DEFAULT_SNAPSHOT_TTL_MS).write(
            root,
            api_key,
            fetched_at_ms,
            &found(),
        );
    }

    #[test]
    fn distinct_credentials_never_share_a_key() {
        assert_ne!(cache_key("http://a", "k1"), cache_key("http://a", "k2"));
        assert_ne!(cache_key("http://a", "k"), cache_key("http://b", "k"));
        assert_eq!(cache_key("http://a", "k"), cache_key("http://a", "k"));
    }

    #[test]
    fn a_missing_cache_has_no_age_and_clear_drops_it() {
        let cache = CatalogCache::new();
        assert_eq!(cache.cached_age(1_000), None);
        cache.clear();
        assert_eq!(cache.cached_age(1_000), None);
    }

    #[test]
    fn ttl_env_falls_back_when_unparseable() {
        // The process env is shared by every test in this binary, so only the fallback path is
        // asserted: an unset variable yields the module default.
        if std::env::var("OMO_CPA_CATALOG_TTL_MS").is_err() {
            assert_eq!(ttl_from_env(), DEFAULT_TTL_MS);
        }
        if std::env::var("OMO_CPA_CATALOG_SNAPSHOT_TTL_MS").is_err() {
            assert_eq!(snapshot_ttl_from_env(), DEFAULT_SNAPSHOT_TTL_MS);
        }
    }

    #[test]
    fn the_cache_reports_age_of_the_stored_entry() {
        let cache = CatalogCache::new();
        {
            let mut shared = cache.shared.lock().expect("lock");
            shared.cached = Some((
                cache_key("http://a", "k"),
                CacheEntry {
                    result: CatalogFetchOk {
                        models: vec![CatalogModel::new("m")],
                        issues: Vec::new(),
                        failures: Default::default(),
                        retained_ids: Vec::new(),
                    },
                    fetched_at: 500,
                    remembered_at: 500,
                    fresh_until: 900,
                },
            ));
        }
        assert_eq!(cache.cached_age(900), Some(400));
    }

    #[test]
    fn a_written_snapshot_round_trips_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        let snapshot = CatalogSnapshot::new(&path, DEFAULT_SNAPSHOT_TTL_MS);
        snapshot.write("http://a", "k", 5, &found());

        let read = snapshot.read("http://a", "k", 6).expect("fresh snapshot");
        assert_eq!(read.result.models.len(), 1);

        let names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(
            names.iter().all(|name| !name.ends_with(".tmp")),
            "temp file left behind: {names:?}"
        );
        assert!(names.iter().any(|name| name == "cpa-catalog-cache.json"));
    }

    #[test]
    fn a_snapshot_past_the_window_is_not_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        let snapshot = CatalogSnapshot::new(&path, 500);
        snapshot.write("http://a", "k", 1_000, &found());
        assert!(snapshot.read("http://a", "k", 1_499).is_some());
        assert!(snapshot.read("http://a", "k", 1_500).is_none());
        // A clock that jumped backwards must not resurrect the entry.
        assert!(snapshot.read("http://a", "k", 999).is_none());
    }

    #[test]
    fn the_fingerprint_is_stable_and_hides_the_credential() {
        assert_eq!(
            key_fingerprint("salt", "secret"),
            key_fingerprint("salt", "secret")
        );
        assert_ne!(
            key_fingerprint("salt", "secret"),
            key_fingerprint("salt", "secret2")
        );
        // The salt is per file: the same credential is not comparable across snapshots.
        assert_ne!(
            key_fingerprint("salt", "secret"),
            key_fingerprint("salt2", "secret")
        );
        assert!(!key_fingerprint("salt", "secret").contains("secret"));
    }

    #[test]
    fn a_snapshot_from_another_build_is_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let snapshot = CatalogSnapshot::new(&path, DEFAULT_SNAPSHOT_TTL_MS);
        snapshot.write("http://a", "k", 5, &found());

        // A file written by a different binary must not be reused, even inside the window.
        let text = std::fs::read_to_string(&path).expect("read");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
        value["writer"] = "some-other-build".into();
        std::fs::write(&path, serde_json::to_string(&value).expect("json")).expect("write");

        assert!(snapshot.read("http://a", "k", 6).is_none());
    }

    #[test]
    fn a_snapshot_without_the_writer_field_is_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let snapshot = CatalogSnapshot::new(&path, DEFAULT_SNAPSHOT_TTL_MS);
        snapshot.write("http://a", "k", 5, &found());

        // A file left by a binary that predates the field is the upgrade case itself: it must not
        // be read just because the rest of the layout still parses.
        let text = std::fs::read_to_string(&path).expect("read");
        let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
        value.as_object_mut().expect("object").remove("writer");
        std::fs::write(&path, serde_json::to_string(&value).expect("json")).expect("write");

        assert!(snapshot.read("http://a", "k", 6).is_none());
    }

    #[test]
    fn a_staged_snapshot_records_this_build_as_its_writer() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let snapshot = CatalogSnapshot::new(&path, DEFAULT_SNAPSHOT_TTL_MS);
        let temp = snapshot
            .stage("http://a", "k", 5, &found())
            .expect("staged");

        // The production path is stage + commit, so the writer check must hold for what it writes.
        let text = std::fs::read_to_string(&temp).expect("read");
        let file: SnapshotFile = serde_json::from_str(&text).expect("json");
        assert_eq!(file.writer, writer_version());
        snapshot.commit(&temp);
        assert!(snapshot.read("http://a", "k", 6).is_some());
    }

    #[test]
    fn parse_warnings_survive_the_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let snapshot = CatalogSnapshot::new(&path, DEFAULT_SNAPSHOT_TTL_MS);
        let mut listed = found();
        listed.issues.push(CatalogIssue {
            kind: CatalogIssueKind::DiscardedMetadata,
            endpoint: CatalogListEndpoint::Codex,
            model_id: "m".to_owned(),
            field: None,
            values: None,
            chosen: None,
            from: None,
            to: None,
            reason: "unknown field".to_owned(),
        });

        snapshot.write("http://a", "k", 5, &listed);

        let read = snapshot.read("http://a", "k", 6).expect("fresh snapshot");
        assert_eq!(read.result.issues, listed.issues);
    }

    #[tokio::test]
    async fn a_fresh_snapshot_answers_without_the_network() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        seeded(&path, UNREACHABLE_ROOT, "k", 1_000);
        let cache = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS);

        let result = cache
            .get(
                &reqwest::Client::new(),
                UNREACHABLE_ROOT,
                "k",
                false,
                2_000,
                DEFAULT_TTL_MS,
            )
            .await;
        let CatalogFetchResult::Ok(ok) = result else {
            panic!("a fresh snapshot must not fall through to the network");
        };
        assert_eq!(ok.models.len(), 1);

        // The snapshot is read once per process, then the memory cache answers. The entry keeps the
        // age of the file it came from, not the moment this process read it.
        assert_eq!(cache.cached_age(2_000), Some(1_000));
    }

    #[tokio::test]
    async fn an_expired_snapshot_falls_through_to_the_network() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        seeded(&path, UNREACHABLE_ROOT, "k", 1_000);
        let cache = CatalogCache::with_snapshot(&path, 500);

        let result = cache
            .get(
                &reqwest::Client::new(),
                UNREACHABLE_ROOT,
                "k",
                false,
                2_000,
                DEFAULT_TTL_MS,
            )
            .await;
        assert!(matches!(result, CatalogFetchResult::Err { .. }));
    }

    #[tokio::test]
    async fn a_snapshot_from_another_credential_is_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        seeded(&path, UNREACHABLE_ROOT, "k1", 1_000);
        let cache = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS);

        let result = cache
            .get(
                &reqwest::Client::new(),
                UNREACHABLE_ROOT,
                "k2",
                false,
                2_000,
                DEFAULT_TTL_MS,
            )
            .await;
        assert!(matches!(result, CatalogFetchResult::Err { .. }));
    }

    #[tokio::test]
    async fn a_corrupt_snapshot_is_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        std::fs::write(&path, "{ not a snapshot").expect("write");
        let cache = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS);

        let result = cache
            .get(
                &reqwest::Client::new(),
                UNREACHABLE_ROOT,
                "k",
                false,
                2_000,
                DEFAULT_TTL_MS,
            )
            .await;
        assert!(matches!(result, CatalogFetchResult::Err { .. }));
    }

    #[test]
    fn clear_removes_the_snapshot_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        seeded(&path, "http://a", "k", 5);
        assert!(path.exists());

        CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS).clear();

        assert!(!path.exists());
    }

    #[test]
    fn a_partial_round_is_never_written_as_the_catalog() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        let snapshot = CatalogSnapshot::new(&path, DEFAULT_SNAPSHOT_TTL_MS);
        let mut clipped = found();
        clipped
            .failures
            .insert(CatalogListEndpoint::Codex, "timeout".to_owned());

        snapshot.write("http://a", "k", 5, &clipped);

        assert!(!path.exists(), "a clipped list must not reach the disk");
    }

    #[tokio::test]
    async fn the_snapshot_holds_the_listed_catalog_without_the_carried_ids() {
        let server = fake_cpa();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let cache = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS);
        // This connection already knows an id the server no longer lists.
        {
            let mut shared = cache.shared.lock().expect("lock");
            shared.cached = Some((
                cache_key(&server.root, "k"),
                CacheEntry {
                    result: found(),
                    fetched_at: 0,
                    remembered_at: 0,
                    fresh_until: 1,
                },
            ));
        }

        let result = cache
            .get(
                &reqwest::Client::new(),
                &server.root,
                "k",
                true,
                2_000,
                DEFAULT_TTL_MS,
            )
            .await;
        let CatalogFetchResult::Ok(ok) = result else {
            panic!("the stand-in answers");
        };
        assert_eq!(
            ok.retained_ids,
            vec!["m".to_owned()],
            "this connection keeps it"
        );

        let next = CatalogSnapshot::new(&path, DEFAULT_SNAPSHOT_TTL_MS)
            .read(&server.root, "k", 3_000)
            .expect("the fetch wrote a snapshot");
        assert!(
            next.result.models.iter().all(|model| model.id != "m"),
            "the next process must not inherit the carried id: {:?}",
            next.result.models
        );
    }

    #[tokio::test]
    async fn a_lapsed_memory_entry_goes_to_the_network_instead_of_its_own_snapshot() {
        let server = fake_cpa();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let cache = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS);
        let client = reqwest::Client::new();

        let first = cache
            .get(&client, &server.root, "k", false, 1_000, 1_000)
            .await;
        assert!(matches!(first, CatalogFetchResult::Ok(_)));
        let after_first = server.hits.load(Ordering::SeqCst);

        let second = cache
            .get(&client, &server.root, "k", false, 2_500, 1_000)
            .await;
        assert!(matches!(second, CatalogFetchResult::Ok(_)));
        assert!(
            server.hits.load(Ordering::SeqCst) > after_first,
            "a lapsed entry must refresh from the server, not from its own snapshot"
        );
    }

    #[tokio::test]
    async fn a_handle_cloned_before_the_snapshot_was_attached_still_deletes_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let cache = CatalogCache::new();
        let early = cache.clone();
        cache.set_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS);
        cache
            .store_snapshot("http://a", "k", 5, found(), cache.generation())
            .await;
        assert!(path.exists());

        early.clear();

        assert!(
            !path.exists(),
            "a clear on the earlier handle must delete the file"
        );
    }

    #[tokio::test]
    async fn a_write_staged_before_a_clear_never_lands() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let cache = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS);
        let stale = cache.generation();
        cache.clear();

        cache
            .store_snapshot("http://a", "k", 5, found(), stale)
            .await;

        assert!(
            !path.exists(),
            "a clear during the fetch must win over the staged list"
        );
    }

    #[tokio::test]
    async fn force_ignores_a_fresh_snapshot() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog-cache.json");
        seeded(&path, UNREACHABLE_ROOT, "k", 1_000);
        let cache = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS);

        let result = cache
            .get(
                &reqwest::Client::new(),
                UNREACHABLE_ROOT,
                "k",
                true,
                2_000,
                DEFAULT_TTL_MS,
            )
            .await;
        assert!(matches!(result, CatalogFetchResult::Err { .. }));
    }

    #[tokio::test]
    async fn a_restarted_process_reuses_the_snapshot_instead_of_refetching() {
        let server = fake_cpa();
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("cpa-catalog.json");
        let client = reqwest::Client::new();

        let first = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS)
            .get(&client, &server.root, "k", false, 1_000, DEFAULT_TTL_MS)
            .await;
        assert!(matches!(first, CatalogFetchResult::Ok(_)));
        let after_first = server.hits.load(Ordering::SeqCst);
        assert!(after_first > 0, "the first process must ask the server");

        let restarted = CatalogCache::with_snapshot(&path, DEFAULT_SNAPSHOT_TTL_MS)
            .get(&client, &server.root, "k", false, 2_000, DEFAULT_TTL_MS)
            .await;
        let CatalogFetchResult::Ok(ok) = restarted else {
            panic!("the snapshot must answer the restarted process");
        };
        assert!(!ok.models.is_empty());
        assert_eq!(
            server.hits.load(Ordering::SeqCst),
            after_first,
            "a restarted process must not ask the server again"
        );

        let expired = CatalogCache::with_snapshot(&path, 500)
            .get(&client, &server.root, "k", false, 5_000, DEFAULT_TTL_MS)
            .await;
        assert!(matches!(expired, CatalogFetchResult::Ok(_)));
        assert!(
            server.hits.load(Ordering::SeqCst) > after_first,
            "an expired snapshot must fall through to the server"
        );
    }
}
