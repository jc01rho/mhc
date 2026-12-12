use maho_ext_api::ExtensionUi;
use std::{collections::HashMap, path::PathBuf, sync::Arc, time::SystemTime};
pub const FRAME_INTERVAL_MS: u64 = 90;

/// Shared-profile braille glyphs in epoch-cycle order (omo abb79507f4).
pub const ULW_LOOP_FOOTER_FRAMES_GLYPHS: [&str; 10] =
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// Shared-profile footer text (omo abb79507f4): `⚡ {glyph} ultraworking` with
/// the glyph from the epoch-anchored 90ms phase, replacing the dotted frames.
pub fn footer_frame(now_ms: i64) -> String {
    format!("⚡ {} ultraworking", utils::loading_spinner_frame(now_ms))
}

/// Milliseconds until the next shared frame boundary (omo 53bda65e39).
pub fn next_repaint_delay_ms(now_ms: i64) -> u64 {
    utils::delay_to_next_loading_spinner_frame(now_ms)
}

fn wall_now_ms() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(0)
}
pub struct FooterRuntime {
    pub ui: Arc<dyn ExtensionUi>,
    pub goal_paths: Vec<PathBuf>,
}
#[derive(Default)]
struct GoalJsonCache {
    entries: HashMap<PathBuf, GoalJsonCacheEntry>,
}
struct GoalJsonCacheEntry {
    modified: SystemTime,
    size: u64,
    raw: Vec<u8>,
    parsed: Option<serde_json::Value>,
}
impl GoalJsonCache {
    fn read(&mut self, path: &PathBuf) -> Option<serde_json::Value> {
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(_) => {
                self.entries.remove(path);
                return None;
            }
        };
        let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        let size = metadata.len();
        let unchanged = self
            .entries
            .get(path)
            .is_some_and(|entry| entry.modified == modified && entry.size == size);
        if unchanged && modified.elapsed().is_ok_and(|age| age.as_millis() >= 2_000) {
            return self
                .entries
                .get(path)
                .and_then(|entry| entry.parsed.clone());
        }
        let raw = match std::fs::read(path) {
            Ok(raw) => raw,
            Err(_) => {
                self.entries.remove(path);
                return None;
            }
        };
        if unchanged && self.entries.get(path).is_some_and(|entry| entry.raw == raw) {
            return self
                .entries
                .get(path)
                .and_then(|entry| entry.parsed.clone());
        }
        let parsed = serde_json::from_slice(&raw).ok();
        self.entries.insert(
            path.clone(),
            GoalJsonCacheEntry {
                modified,
                size,
                raw,
                parsed: parsed.clone(),
            },
        );
        parsed
    }
    fn clear(&mut self) {
        self.entries.clear();
    }
}
pub fn goal_active(runtime: &FooterRuntime) -> bool {
    goal_active_cached(runtime, &mut GoalJsonCache::default())
}
fn goal_active_cached(runtime: &FooterRuntime, cache: &mut GoalJsonCache) -> bool {
    for path in &runtime.goal_paths {
        if let Some(value) = cache.read(path)
            && value["version"] == 1
            && value["goal"].is_object()
            && value["goal"]["status"].is_string()
        {
            return value["goal"]["status"] == "active";
        }
    }
    false
}
#[derive(Default)]
pub struct FooterStatus {
    runtime: Option<FooterRuntime>,
    now_ms: i64,
    /// Explicit anchor set via `set_now_ms` (tests driving the epoch clock).
    /// `sync()` seeds the first frame from this anchor when present and from
    /// the wall clock otherwise, so the production shared-origin contract
    /// (omo 53bda65e39) is unchanged for unanchored footers.
    anchored: bool,
    published: bool,
    active: bool,
    pub running: bool,
    timer: Option<tokio::task::JoinHandle<()>>,
    goal_cache: GoalJsonCache,
}
pub fn sync_shared(
    footer: &Arc<std::sync::Mutex<FooterStatus>>,
    ctx: &maho_ext_api::ExtensionContext,
    active: bool,
) {
    let mut state = footer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    state.sync_context(ctx, active);
    if !state.running || state.timer.is_some() {
        return;
    }
    let weak = Arc::downgrade(footer);
    state.timer = Some(tokio::spawn(async move {
        loop {
            let delay = {
                let Some(footer) = weak.upgrade() else {
                    break;
                };
                let mut state = footer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if !state.running {
                    break;
                }
                state.tick_at(wall_now_ms());
                next_repaint_delay_ms(state.now_ms)
            };
            tokio::time::sleep(std::time::Duration::from_millis(delay.max(1))).await;
        }
    }));
}
impl Drop for FooterStatus {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
    }
}
impl FooterStatus {
    pub fn sync_context(&mut self, ctx: &maho_ext_api::ExtensionContext, active: bool) {
        if !ctx.has_ui {
            self.dispose();
            return;
        }
        let id = ctx.session_manager.session_id();
        let mut encoded = String::new();
        for byte in id.bytes() {
            if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
                encoded.push(char::from(byte));
            } else {
                encoded.push_str(&format!("%{byte:02X}"));
            }
        }
        let mut paths = Vec::new();
        if let Some(file) = &ctx.goal_store_file {
            paths.push(file.clone());
        }
        paths.push(ctx.cwd.join(".omo/goal").join(format!("{encoded}.json")));
        self.sync(
            Some(FooterRuntime {
                ui: Arc::clone(&ctx.ui),
                goal_paths: paths,
            }),
            active,
        );
    }
    pub fn sync(&mut self, runtime: Option<FooterRuntime>, active: bool) {
        if runtime.is_some() {
            self.runtime = runtime;
        }
        self.active = active;
        if self
            .runtime
            .as_ref()
            .is_none_or(|r| !active || !goal_active_cached(r, &mut self.goal_cache))
        {
            self.stop();
            return;
        }
        if self.running {
            return;
        }
        if !self.anchored {
            self.now_ms = wall_now_ms();
        }
        self.publish();
        self.running = true;
    }
    pub fn tick(&mut self) {
        self.tick_at(wall_now_ms());
    }
    /// Repaint at an explicit wall-clock instant: the glyph is the shared
    /// epoch phase, so staggered footers align (omo 53bda65e39).
    pub fn tick_at(&mut self, now_ms: i64) {
        if self
            .runtime
            .as_ref()
            .is_none_or(|r| !self.active || !goal_active_cached(r, &mut self.goal_cache))
        {
            self.stop();
            return;
        }
        self.now_ms = now_ms;
        self.publish();
    }
    pub fn set_now_ms(&mut self, now_ms: i64) {
        self.now_ms = now_ms;
        self.anchored = true;
    }
    /// Number of goal files whose parsed JSON is cached (dispose empties it).
    pub fn cached_goal_count(&self) -> usize {
        self.goal_cache.entries.len()
    }
    pub fn dispose(&mut self) {
        self.active = false;
        self.stop();
        self.runtime = None;
        self.goal_cache.clear();
    }
    fn publish(&mut self) {
        if let Some(runtime) = &self.runtime {
            // `set_status` takes `Option<&str>` and consumes it synchronously;
            // keep the owned frame alive in a local across the call.
            let frame = footer_frame(self.now_ms);
            runtime.ui.set_status("ulw-loop", Some(frame.as_str()));
            self.published = true;
        }
    }
    fn stop(&mut self) {
        if let Some(timer) = self.timer.take() {
            timer.abort();
        }
        self.running = false;
        if self.published
            && let Some(runtime) = &self.runtime
        {
            runtime.ui.set_status("ulw-loop", None);
        }
        self.published = false;
        self.now_ms = 0;
        self.anchored = false;
    }
}
