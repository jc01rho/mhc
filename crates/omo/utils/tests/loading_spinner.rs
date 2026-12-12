use utils::{LOADING_SPINNER_FRAME_MS, delay_to_next_loading_spinner_frame, loading_spinner_frame};

/// Upstream abb79507f4/53bda65e39: staggered surfaces share the epoch phase.
#[test]
fn staggered_starts_share_the_epoch_phase() {
    assert_eq!(LOADING_SPINNER_FRAME_MS, 90);
    // A surface starting at 100ms and one starting at 150ms both show ⠙,
    // and both repaint at 180ms showing ⠹ (53bda65e39 alignment test).
    assert_eq!(loading_spinner_frame(100), "⠙");
    assert_eq!(loading_spinner_frame(150), "⠙");
    assert_eq!(loading_spinner_frame(180), "⠹");
    assert_eq!(delay_to_next_loading_spinner_frame(100), 80);
    assert_eq!(delay_to_next_loading_spinner_frame(150), 30);
    assert_eq!(delay_to_next_loading_spinner_frame(180), 90);
}
