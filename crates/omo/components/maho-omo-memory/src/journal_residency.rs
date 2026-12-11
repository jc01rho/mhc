//! How long a session's journal keeps its parsed transcript in memory after its last settle.
//! Each journal caches every row of its session, and a shared host restores hundreds of parked
//! sessions (senpi#8168), so a journal idle this long drops its rows and reloads them from disk
//! on its next settle. Sessions settling in the same mass wake stay well inside the window and
//! keep answering from the cache (#14351).
//!
//! Eviction is lazy, driven by the next `journal_for` call: if no session ever opens a journal
//! again, idle rows stay resident until the process exits or a later settle triggers the sweep.
//! That is deliberate — the hot path is a mass wake (`journal_for` runs constantly), and a
//! background timer would add a wakeup source for a bounded leak the next settle reclaims.

use std::collections::BTreeMap;
use std::path::PathBuf;

use memory_core::journal::store::{TranscriptJournal, TranscriptJournalOptions};

/// How long a journal stays resident after its last use.
pub const JOURNAL_IDLE_EVICTION_MS: i64 = 10 * 60 * 1000;

pub(crate) struct Resident {
    pub(crate) journal: TranscriptJournal,
    pub(crate) last_used_at: i64,
}

/// The resident set in session-id order (`BTreeMap`): eviction scans every entry and drops
/// each whose last use is at or past the idle window, so ordering never decides who survives.
pub struct JournalResidency {
    transcripts: PathBuf,
    pub(crate) resident: BTreeMap<String, Resident>,
}

impl JournalResidency {
    pub fn new(transcripts: PathBuf) -> Self {
        Self {
            transcripts,
            resident: BTreeMap::new(),
        }
    }

    fn evict_idle(&mut self, at: i64) {
        let mut evicted = Vec::new();
        for (session_id, entry) in &self.resident {
            if at - entry.last_used_at >= JOURNAL_IDLE_EVICTION_MS {
                evicted.push(session_id.clone());
            }
        }
        for session_id in evicted {
            if let Some(entry) = self.resident.remove(&session_id) {
                entry.journal.release_cache();
            }
        }
    }

    pub fn journal_for(&mut self, session_id: &str, now: i64) -> &TranscriptJournal {
        let mut cached = self.resident.remove(session_id);
        self.evict_idle(now);
        let journal = match cached.take() {
            Some(entry) => entry.journal,
            None => TranscriptJournal::new(TranscriptJournalOptions::new(
                self.transcripts.join(session_id),
            )),
        };
        self.resident.insert(
            session_id.to_string(),
            Resident {
                journal,
                last_used_at: now,
            },
        );
        &self.resident[session_id].journal
    }

    /// Drops the session's cached rows and its resident entry; the journal on disk is kept.
    pub fn release(&mut self, session_id: &str) {
        if let Some(entry) = self.resident.remove(session_id) {
            entry.journal.release_cache();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use memory_core::journal::entries::TranscriptProjection;

    fn turn(id: &str, text: &str) -> TranscriptProjection {
        TranscriptProjection::User {
            message_id: id.to_string(),
            text: text.to_string(),
        }
    }

    #[test]
    fn idle_journals_drop_rows_after_the_window_and_live_ones_keep_them() {
        let root = tempfile::tempdir().unwrap();
        let mut residency = JournalResidency::new(root.path().into());
        for index in 0..50 {
            let id = format!("parked-{index}");
            residency
                .journal_for(&id, 1_000_000)
                .reconcile(&[turn("u0", "question")])
                .unwrap();
        }
        let live_at = 1_000_000 + JOURNAL_IDLE_EVICTION_MS;
        residency
            .journal_for("live", live_at)
            .reconcile(&[turn("u0", "question")])
            .unwrap();
        for index in 0..50 {
            let id = format!("parked-{index}");
            assert!(
                !residency.resident.contains_key(&id),
                "{id} should be evicted"
            );
        }
        assert!(residency.resident.contains_key("live"));
    }

    #[test]
    fn settling_inside_the_window_evicts_nothing() {
        let root = tempfile::tempdir().unwrap();
        let mut residency = JournalResidency::new(root.path().into());
        for index in 0..50 {
            let id = format!("storm-{index}");
            residency
                .journal_for(&id, 1_000_000)
                .reconcile(&[turn("u0", "question")])
                .unwrap();
        }
        residency
            .journal_for("probe", 1_000_000 + JOURNAL_IDLE_EVICTION_MS - 1)
            .reconcile(&[turn("p0", "probe")])
            .unwrap();
        assert_eq!(residency.resident.len(), 51);
    }

    #[test]
    fn evicted_session_reloads_without_duplicating_rows() {
        let root = tempfile::tempdir().unwrap();
        let mut residency = JournalResidency::new(root.path().into());
        residency
            .journal_for("session-0", 1_000_000)
            .reconcile(&[turn("u0", "one"), turn("u1", "two")])
            .unwrap();
        residency
            .journal_for("other", 1_000_000 + JOURNAL_IDLE_EVICTION_MS)
            .reconcile(&[turn("p0", "probe")])
            .unwrap();
        let result = residency
            .journal_for("session-0", 1_000_000 + JOURNAL_IDLE_EVICTION_MS + 1)
            .reconcile(&[turn("u0", "one"), turn("u1", "two"), turn("u2", "three")])
            .unwrap();
        assert_eq!(result.appended, 1);
        assert_eq!(result.skipped, 2);
        let entries = residency
            .journal_for("session-0", 1_000_000 + JOURNAL_IDLE_EVICTION_MS + 2)
            .read_entries()
            .unwrap();
        assert_eq!(entries.len(), 3);
    }

    #[test]
    fn release_drops_cached_rows_and_keeps_the_journal_on_disk() {
        let root = tempfile::tempdir().unwrap();
        let mut residency = JournalResidency::new(root.path().into());
        residency
            .journal_for("session-alpha", 1_000_000)
            .reconcile(&[turn("u0", "one")])
            .unwrap();
        residency.release("session-alpha");
        let reopened = residency.journal_for("session-alpha", 1_000_001);
        assert_eq!(reopened.read_entries().unwrap().len(), 1);
    }
}
