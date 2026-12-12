//! Shared braille spinner profile (omo abb79507f4, 53bda65e39, f4f14bb344):
//! one 90 ms frame cadence from the Unix-epoch origin, so every surface
//! (task rows, memory reflection, the ultrawork footer, startup toasts)
//! paints the same glyph at the same wall-clock boundary regardless of
//! when it started.

pub const LOADING_SPINNER_FRAME_MS: i64 = 90;

const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

/// The glyph for `now_ms` (epoch milliseconds). Negative times wrap into the cycle.
pub fn loading_spinner_frame(now_ms: i64) -> &'static str {
    // rem_euclid keeps negative times in 0..10 like upstream's `phase < 0 ? phase + length : phase`.
    let phase = now_ms
        .div_euclid(LOADING_SPINNER_FRAME_MS)
        .rem_euclid(FRAMES.len() as i64) as usize;
    FRAMES[phase]
}

/// Milliseconds until the next shared frame boundary strictly after `now_ms`.
/// On a boundary this returns a full frame, matching upstream
/// `delayToNextLoadingSpinnerFrame`.
pub fn delay_to_next_loading_spinner_frame(now_ms: i64) -> u64 {
    let next = (now_ms.div_euclid(LOADING_SPINNER_FRAME_MS) + 1) * LOADING_SPINNER_FRAME_MS;
    u64::try_from(next - now_ms).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_at_epoch_and_boundaries() {
        // Full 10-frame cycle + negative wrap. The duplicated profile in
        // `maho-cli::startup_loading_indicator` pins the same literal
        // vectors in its own test; the two tests do not import each other.
        let cycle: Vec<&str> = (0..10)
            .map(|index| loading_spinner_frame(index * LOADING_SPINNER_FRAME_MS))
            .collect();
        assert_eq!(cycle, ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]);
        let wrapped: Vec<&str> = (-10..0)
            .map(|index| loading_spinner_frame(index * LOADING_SPINNER_FRAME_MS))
            .collect();
        assert_eq!(wrapped, ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]);
        assert_eq!(loading_spinner_frame(0), "⠋");
        assert_eq!(loading_spinner_frame(89), "⠋");
        assert_eq!(loading_spinner_frame(90), "⠙");
        assert_eq!(loading_spinner_frame(180), "⠹");
        assert_eq!(loading_spinner_frame(900), "⠋");
        assert_eq!(loading_spinner_frame(-1), "⠏");
        assert_eq!(loading_spinner_frame(-90), "⠏");
    }

    #[test]
    fn delay_to_next_boundary() {
        assert_eq!(delay_to_next_loading_spinner_frame(0), 90);
        assert_eq!(delay_to_next_loading_spinner_frame(20), 70);
        assert_eq!(delay_to_next_loading_spinner_frame(89), 1);
        assert_eq!(delay_to_next_loading_spinner_frame(90), 90);
        assert_eq!(delay_to_next_loading_spinner_frame(100), 80);
        assert_eq!(delay_to_next_loading_spinner_frame(-1), 1);
    }
}
