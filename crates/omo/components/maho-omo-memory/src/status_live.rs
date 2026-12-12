pub const FRAME_INTERVAL_MS: u64 = 320;
pub const MEMORY_REFLECTING_FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

fn wall_now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(0)
}

/// One shared braille profile at 90ms from the epoch origin (omo abb79507f4):
/// the glyph comes from the wall clock, not a per-run counter, so staggered
/// surfaces repaint in phase. `FRAME_INTERVAL_MS` stays the legacy driver
/// cadence name; the repaint delay is [`next_repaint_delay_ms`].
pub fn spinner_frame_at(now_ms: i64) -> &'static str {
    utils::loading_spinner_frame(now_ms)
}

/// Milliseconds until the next shared 90ms boundary (omo 53bda65e39). On a
/// boundary this is a full frame.
pub fn next_repaint_delay_ms(now_ms: i64) -> u64 {
    utils::delay_to_next_loading_spinner_frame(now_ms)
}
pub trait MemoryFooterUi {
    fn set_status(&mut self, key: &str, text: &str);
    fn begin_refresh(&mut self) -> Option<crate::wiring_context::StatusHandle> {
        None
    }
}
impl MemoryFooterUi for crate::wiring_context::StatusHandle {
    fn set_status(&mut self, key: &str, text: &str) {
        Self::set_status(self, key, Some(text));
    }
    fn begin_refresh(&mut self) -> Option<crate::wiring_context::StatusHandle> {
        Some(crate::wiring_context::sequenced_status(self))
    }
}
pub trait MemoryFooterProbe {
    fn fingerprint(&mut self, identity: &str) -> Result<Option<String>, String>;
    fn refresh_segments(&mut self, identity: &str) -> Result<Option<String>, String>;
}
struct ActiveFrame {
    identity: String,
    run_id: String,
}
/// Footer paint state, keyed by session.
///
/// A reflection run is reserved per identity, so several bound sessions can share one active run.
/// Only the sessions the run reads (its `conversationIds`) may paint its spinner: the state is kept
/// per session, and the ticker paints each session's own UI, so an idle session never shows another
/// session's run.
#[derive(Default)]
pub struct MemoryFooterLive {
    frames: std::collections::BTreeMap<String, ActiveFrame>,
    fingerprints: std::collections::BTreeMap<String, Option<String>>,
    /// Per-session recompute generation (#14837): only the newest recompute records its fingerprint.
    generations: std::collections::BTreeMap<String, u64>,
    /// Last painted epoch millisecond. `activate()` reseeds it from the wall
    /// clock so a first paint after idle shows the current shared phase
    /// instead of a stale leftover; tests that pin exact glyphs call
    /// `set_now_ms`/`tick_session_at` explicitly.
    now_ms: i64,
    now_is_explicit: bool,
    disposed: bool,
}
impl MemoryFooterLive {
    pub fn activate(
        &mut self,
        session: &str,
        identity: &str,
        run_id: &str,
        ui: &mut dyn MemoryFooterUi,
    ) {
        if self.disposed {
            return;
        }
        if let Some(frame) = self.frames.get_mut(session) {
            if frame.run_id == run_id && frame.identity == identity {
                return;
            }
            frame.identity = identity.into();
            frame.run_id = run_id.into();
            if !self.now_is_explicit && self.now_ms == 0 {
                self.now_ms = wall_now_ms();
            }
            self.publish(session, ui);
            return;
        }
        if !self.now_is_explicit && self.now_ms == 0 {
            self.now_ms = wall_now_ms();
        }
        self.frames.insert(
            session.into(),
            ActiveFrame {
                identity: identity.into(),
                run_id: run_id.into(),
            },
        );
        self.publish(session, ui);
    }
    pub fn settle(
        &mut self,
        session: &str,
        identity: &str,
        run_id: &str,
        ui: &mut dyn MemoryFooterUi,
        probe: &mut dyn MemoryFooterProbe,
    ) {
        if self.disposed {
            return;
        }
        match self.frames.get(session) {
            // An unscoped spinner (bound while a run was already in flight) settles with any run.
            Some(frame) if frame.run_id == run_id || frame.run_id.is_empty() => {
                self.frames.remove(session);
            }
            Some(_) => return,
            None => {
                self.refresh(session, identity, ui, probe);
                return;
            }
        }
        self.fingerprints.remove(session);
        self.recompute(session, identity, ui, probe);
    }
    fn publish(&self, session: &str, ui: &mut dyn MemoryFooterUi) {
        if self.disposed {
            return;
        }
        if let Some(frame) = self.frames.get(session) {
            ui.set_status(
                crate::status::MEMORY_STATUS_KEY,
                &format!(
                    "mem:{} {} reflecting",
                    frame.identity,
                    spinner_frame_at(self.now_ms)
                ),
            );
        }
    }
    /// Reflects a bind-time in-flight run: the session paints a spinner until a launch names it.
    pub fn set_active(
        &mut self,
        session: &str,
        identity: &str,
        active: bool,
        ui: &mut dyn MemoryFooterUi,
        probe: &mut dyn MemoryFooterProbe,
    ) {
        if self.disposed {
            return;
        }
        if active {
            if !self.frames.contains_key(session) {
                self.frames.insert(
                    session.into(),
                    ActiveFrame {
                        identity: identity.into(),
                        run_id: String::new(),
                    },
                );
            }
            self.publish(session, ui);
            return;
        }
        match self.frames.get(session) {
            Some(frame) if frame.run_id.is_empty() => {
                self.frames.remove(session);
                self.fingerprints.remove(session);
                self.recompute(session, identity, ui, probe);
            }
            Some(_) => {}
            None => self.recompute(session, identity, ui, probe),
        }
    }
    pub fn tick_session(&mut self, session: &str, ui: &mut dyn MemoryFooterUi) {
        if self.disposed || !self.frames.contains_key(session) {
            return;
        }
        // Legacy driver entry point: repaint at the current wall-clock epoch
        // phase instead of advancing a shared counter, so interleaved
        // sessions cannot run the phase ahead of the shared 90ms grid and a
        // late activate() paints the current phase, not a leftover one.
        self.tick_session_at(session, ui, wall_now_ms());
    }
    /// Repaint one session at an explicit wall-clock instant (production driver):
    /// the glyph is the shared epoch phase at `now_ms`, not a tick count.
    pub fn tick_session_at(&mut self, session: &str, ui: &mut dyn MemoryFooterUi, now_ms: i64) {
        if self.disposed || !self.frames.contains_key(session) {
            return;
        }
        self.now_ms = now_ms;
        self.publish(session, ui);
    }
    /// Set the shared-phase anchor without publishing (a late joiner paints the
    /// current phase on its next publish instead of restarting at ⠋).
    pub fn set_now_ms(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        self.now_is_explicit = true;
    }
    /// Seed the anchor from a caller-supplied clock unless an explicit test
    /// anchor was set. Production `activate()` paths pass their `now_ms`.
    pub fn seed_now_ms(&mut self, now_ms: i64) {
        if !self.now_is_explicit {
            self.now_ms = now_ms;
        }
    }
    pub fn now_ms(&self) -> i64 {
        self.now_ms
    }
    pub fn start_recompute(&mut self, session: &str) -> u64 {
        let next = self.generations.get(session).copied().unwrap_or(0) + 1;
        self.generations.insert(session.into(), next);
        next
    }
    pub fn is_current_generation(&self, session: &str, generation: u64) -> bool {
        self.generations.get(session).copied() == Some(generation)
    }
    pub fn finish_recompute(
        &mut self,
        session: &str,
        generation: u64,
        fingerprint: Option<String>,
        text: Option<String>,
        ui: &mut dyn MemoryFooterUi,
        sequenced: Option<&crate::wiring_context::StatusHandle>,
    ) {
        if !self.is_current_generation(session, generation) {
            return;
        }
        let Some(text) = text else {
            return;
        };
        if !self.disposed && !self.frames.contains_key(session) {
            self.fingerprints.insert(session.into(), fingerprint);
            if let Some(handle) = sequenced {
                handle.set_status(crate::status::MEMORY_STATUS_KEY, Some(&text));
            } else {
                ui.set_status(crate::status::MEMORY_STATUS_KEY, &text);
            }
        }
    }
    fn recompute(
        &mut self,
        session: &str,
        identity: &str,
        ui: &mut dyn MemoryFooterUi,
        probe: &mut dyn MemoryFooterProbe,
    ) {
        let sequenced = ui.begin_refresh();
        let mine = self.start_recompute(session);
        let Ok(fingerprint) = probe.fingerprint(identity) else {
            return;
        };
        if !self.is_current_generation(session, mine) {
            return;
        }
        if fingerprint.is_some() && self.fingerprints.get(session) == Some(&fingerprint) {
            return;
        }
        let Ok(text) = probe.refresh_segments(identity) else {
            return;
        };
        self.finish_recompute(session, mine, fingerprint, text, ui, sequenced.as_ref());
    }
    pub fn refresh(
        &mut self,
        session: &str,
        identity: &str,
        ui: &mut dyn MemoryFooterUi,
        probe: &mut dyn MemoryFooterProbe,
    ) {
        if self.disposed || self.frames.contains_key(session) {
            return;
        }
        self.recompute(session, identity, ui, probe);
    }
    pub fn animating_sessions(&self) -> Vec<String> {
        if self.disposed {
            return Vec::new();
        }
        self.frames.keys().cloned().collect()
    }
    pub fn stop_session(&mut self, session: &str) {
        self.frames.remove(session);
        self.fingerprints.remove(session);
        let _ = self.start_recompute(session);
    }
    pub fn stop(&mut self) {
        self.frames.clear();
        self.fingerprints.clear();
        for generation in self.generations.values_mut() {
            *generation += 1;
        }
    }
    pub fn dispose(&mut self) {
        self.disposed = true;
        self.stop();
    }
    pub fn is_animating_session(&self, session: &str) -> bool {
        !self.disposed && self.frames.contains_key(session)
    }
    pub fn is_animating(&self) -> bool {
        !self.disposed && !self.frames.is_empty()
    }
    pub fn is_disposed(&self) -> bool {
        self.disposed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Default)]
    struct Ui(Vec<String>);
    impl MemoryFooterUi for Ui {
        fn set_status(&mut self, key: &str, text: &str) {
            assert_eq!(key, "memory");
            self.0.push(text.into());
        }
    }
    #[derive(Default)]
    struct Probe {
        fingerprint: Option<String>,
        calls: usize,
        fail: bool,
    }
    impl MemoryFooterProbe for Probe {
        fn fingerprint(&mut self, _: &str) -> Result<Option<String>, String> {
            if self.fail {
                Err("git".into())
            } else {
                Ok(self.fingerprint.clone())
            }
        }
        fn refresh_segments(&mut self, id: &str) -> Result<Option<String>, String> {
            self.calls += 1;
            Ok(Some(format!("mem:{id} 2h ago* (+4)")))
        }
    }
    #[test]
    fn animation_cadence_is_the_shared_90ms_profile() {
        // Legacy driver cadence name kept for callers; the shared profile is 90ms.
        assert_eq!(FRAME_INTERVAL_MS, 320);
        assert_eq!(next_repaint_delay_ms(0), 90);
        assert_eq!(next_repaint_delay_ms(100), 80);
        assert_eq!(spinner_frame_at(180), "⠹");
    }

    #[test]
    fn staggered_surfaces_share_the_epoch_phase() {
        // omo 53bda65e39: a surface starting at 100ms and one at 150ms both
        // show ⠙ and repaint together at 180ms.
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        live.set_now_ms(100);
        live.activate("session", "agent", "run", &mut ui);
        assert_eq!(ui.0, ["mem:agent ⠙ reflecting"]);
        live.tick_session_at("session", &mut ui, 180);
        assert_eq!(ui.0.last().unwrap(), "mem:agent ⠹ reflecting");
        assert_eq!(next_repaint_delay_ms(150), 30);
    }
    #[test]
    fn activate_and_settle_publish_and_restore() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe::default();
        live.activate("session", "agent", "run", &mut ui);
        assert!(
            ui.0.len() == 1
                && ui.0[0].starts_with("mem:agent ")
                && ui.0[0].ends_with(" reflecting"),
            "{:?}",
            ui.0
        );
        live.settle("session", "agent", "run", &mut ui, &mut probe);
        assert_eq!(ui.0.last().unwrap(), "mem:agent 2h ago* (+4)");
        assert!(!live.is_animating());
    }
    #[test]
    fn repeated_activation_preserves_current_frame() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        live.activate("session", "agent", "run", &mut ui);
        live.tick_session_at("session", &mut ui, 90);
        live.activate("session", "agent", "run", &mut ui);
        assert_eq!(ui.0.len(), 2);
        live.tick_session_at("session", &mut ui, 180);
        assert_eq!(ui.0[2], "mem:agent ⠹ reflecting");
    }
    #[test]
    fn changed_head_invalidates_cached_footer() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe {
            fingerprint: Some("old".into()),
            ..Default::default()
        };
        live.refresh("session", "agent", &mut ui, &mut probe);
        probe.fingerprint = Some("new".into());
        live.refresh("session", "agent", &mut ui, &mut probe);
        assert_eq!(probe.calls, 2);
        assert_eq!(ui.0.len(), 2);
    }
    #[test]
    fn active_spinner_is_not_overwritten_by_refresh() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe::default();
        live.activate("session", "agent", "run", &mut ui);
        live.refresh("session", "agent", &mut ui, &mut probe);
        assert_eq!(probe.calls, 0);
        assert!(
            ui.0.len() == 1
                && ui.0[0].starts_with("mem:agent ")
                && ui.0[0].ends_with(" reflecting"),
            "{:?}",
            ui.0
        );
    }
    #[test]
    fn probe_failure_emits_no_status() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe {
            fail: true,
            ..Default::default()
        };
        live.refresh("session", "agent", &mut ui, &mut probe);
        assert!(ui.0.is_empty());
        assert_eq!(probe.calls, 0);
    }
    #[test]
    fn frames_wrap_and_settle_restores() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe::default();
        live.set_now_ms(0);
        live.activate("session", "agent", "run", &mut ui);
        for index in 1..=10 {
            live.tick_session_at("session", &mut ui, index * 90);
        }
        assert_eq!(
            &ui.0[1..4],
            [
                "mem:agent ⠙ reflecting",
                "mem:agent ⠹ reflecting",
                "mem:agent ⠸ reflecting"
            ]
        );
        assert_eq!(ui.0[10], ui.0[0]);
        assert!(live.is_animating_session("session"));
        live.settle("session", "agent", "run", &mut ui, &mut probe);
        assert!(!live.is_animating());
        assert_eq!(ui.0.last().unwrap(), "mem:agent 2h ago* (+4)");
    }
    #[test]
    fn stable_probe_skips_and_restore_bypasses_dedupe() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe {
            fingerprint: Some("sha".into()),
            ..Default::default()
        };
        for _ in 0..2 {
            live.refresh("session", "agent", &mut ui, &mut probe);
        }
        assert_eq!(probe.calls, 1);
        live.activate("session", "agent", "run", &mut ui);
        live.refresh("session", "agent", &mut ui, &mut probe);
        assert_eq!(probe.calls, 1);
        live.settle("session", "agent", "run", &mut ui, &mut probe);
        assert_eq!(probe.calls, 2);
    }
    #[test]
    fn missing_probe_always_refreshes_and_errors_are_silent() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe::default();
        for _ in 0..2 {
            live.refresh("session", "agent", &mut ui, &mut probe);
        }
        assert_eq!(probe.calls, 2);
        probe.fail = true;
        live.refresh("session", "agent", &mut ui, &mut probe);
        assert_eq!(ui.0.len(), 2);
    }
    #[test]
    fn one_session_never_paints_another_sessions_spinner() {
        let mut live = MemoryFooterLive::default();
        let mut first = Ui::default();
        let mut second = Ui::default();
        live.set_now_ms(0);
        live.activate("one", "agent", "run", &mut first);
        assert_eq!(live.animating_sessions(), ["one"]);
        live.tick_session_at("two", &mut second, 90);
        live.activate("two", "agent", "other-run", &mut second);
        live.tick_session_at("one", &mut first, 90);
        assert_eq!(
            first.0,
            ["mem:agent ⠋ reflecting", "mem:agent ⠙ reflecting"]
        );
        assert!(
            second.0.len() == 1 && second.0[0].ends_with(" reflecting"),
            "{:?}",
            second.0
        );
        live.settle("one", "agent", "run", &mut first, &mut Probe::default());
        assert_eq!(live.animating_sessions(), ["two"]);
        assert!(
            second.0.len() == 1 && second.0[0].ends_with(" reflecting"),
            "{:?}",
            second.0
        );
    }
    #[test]
    fn settle_of_another_run_keeps_the_spinner() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe::default();
        live.activate("session", "agent", "run-b", &mut ui);
        live.settle("session", "agent", "run-a", &mut ui, &mut probe);
        assert!(live.is_animating_session("session"));
        assert!(
            ui.0.len() == 1
                && ui.0[0].starts_with("mem:agent ")
                && ui.0[0].ends_with(" reflecting"),
            "{:?}",
            ui.0
        );
        assert_eq!(probe.calls, 0);
    }
    #[test]
    fn settle_without_a_spinner_still_refreshes_the_line() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe::default();
        live.settle("session", "agent", "run", &mut ui, &mut probe);
        assert_eq!(ui.0, ["mem:agent 2h ago* (+4)"]);
    }
    #[test]
    fn stop_session_leaves_other_sessions_animating() {
        let mut live = MemoryFooterLive::default();
        let mut first = Ui::default();
        let mut second = Ui::default();
        live.activate("one", "agent", "run", &mut first);
        live.activate("two", "agent", "run", &mut second);
        live.stop_session("one");
        assert_eq!(live.animating_sessions(), ["two"]);
        live.tick_session_at("one", &mut first, 90);
        assert!(
            first.0.len() == 1 && first.0[0].ends_with(" reflecting"),
            "{:?}",
            first.0
        );
    }
    #[test]
    fn disposed_footer_ignores_activity_and_refresh() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe::default();
        live.dispose();
        live.activate("session", "agent", "run", &mut ui);
        live.refresh("session", "agent", &mut ui, &mut probe);
        live.tick_session_at("session", &mut ui, 90);
        assert!(ui.0.is_empty());
        assert_eq!(probe.calls, 0);
        assert!(live.animating_sessions().is_empty());
    }
    #[test]
    fn stop_allows_restart_dispose_is_terminal() {
        let mut live = MemoryFooterLive::default();
        let mut ui = Ui::default();
        let mut probe = Probe::default();
        live.activate("session", "agent", "run", &mut ui);
        live.stop();
        live.tick_session_at("session", &mut ui, 90);
        assert_eq!(ui.0.len(), 1);
        live.activate("session", "agent", "run", &mut ui);
        assert_eq!(ui.0.len(), 2);
        live.dispose();
        live.tick_session_at("session", &mut ui, 90);
        live.activate("session", "agent", "run", &mut ui);
        live.refresh("session", "agent", &mut ui, &mut probe);
        assert_eq!(ui.0.len(), 2);
    }

    #[test]
    fn stale_recompute_never_records_fingerprint_so_restore_replaces_spinner() {
        let published = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut ui = crate::wiring_context::StatusHandle::from_fallible({
            let published = std::sync::Arc::clone(&published);
            std::sync::Arc::new(move |_key, text| {
                published
                    .lock()
                    .expect("published lock")
                    .push(text.map(str::to_owned));
                Ok(())
            })
        });
        let mut live = MemoryFooterLive::default();
        let mut probe = Probe {
            fingerprint: Some("head|clean".into()),
            ..Default::default()
        };

        let seq1 = ui.begin_refresh();
        let gen1 = live.start_recompute("session");
        let seq2 = ui.begin_refresh();
        let gen2 = live.start_recompute("session");
        live.finish_recompute(
            "session",
            gen2,
            Some("head|clean".into()),
            Some("mem:agent just now".into()),
            &mut ui,
            seq2.as_ref(),
        );

        live.set_now_ms(0);
        live.set_active("session", "agent", true, &mut ui, &mut probe);
        assert_eq!(
            published
                .lock()
                .expect("published lock")
                .last()
                .expect("spinner frame")
                .as_deref(),
            Some("mem:agent ⠋ reflecting")
        );

        live.frames.remove("session");
        live.fingerprints.remove("session");
        let seq3 = ui.begin_refresh();
        let gen3 = live.start_recompute("session");

        live.finish_recompute(
            "session",
            gen1,
            Some("head|clean".into()),
            Some("mem:agent just now".into()),
            &mut ui,
            seq1.as_ref(),
        );
        assert!(!live.fingerprints.contains_key("session"));
        assert_eq!(
            published
                .lock()
                .expect("published lock")
                .last()
                .expect("spinner still shown")
                .as_deref(),
            Some("mem:agent ⠋ reflecting")
        );

        live.finish_recompute(
            "session",
            gen3,
            Some("head|clean".into()),
            Some("mem:agent just now".into()),
            &mut ui,
            seq3.as_ref(),
        );
        assert_eq!(
            published
                .lock()
                .expect("published lock")
                .last()
                .expect("restored line")
                .as_deref(),
            Some("mem:agent just now")
        );
    }
}
