//! Port of senpi `packages/tui/src/viewport-shift.ts` (#3649, #3669).

/// For each `shift` in 1..`length`, how many rows the rows ending at `end` (read upwards) keep
/// matching the same rows read `shift` rows higher: the Z-array of `lines[end - 1]`,
/// `lines[end - 2]`, ... over `length` rows.
fn upward_repeat_lengths(lines: &[String], end: usize, length: usize) -> Vec<usize> {
    let at = |index: usize| lines.get(end.wrapping_sub(1 + index));
    let mut lengths = vec![0usize; length];
    let (mut left, mut right) = (0usize, 0usize);
    for index in 1..length {
        let mut matched = if index < right {
            (right - index).min(lengths[index - left])
        } else {
            0
        };
        while index + matched < length && at(matched) == at(index + matched) {
            matched += 1;
        }
        lengths[index] = matched;
        if index + matched > right {
            left = index;
            right = index + matched;
        }
    }
    lengths
}

/// A check, per shift, of whether the new frame reads as the old one with `shift` rows inserted
/// above `prev_viewport_top`: the rows at `prev_viewport_top..+shift` are the old rows right above
/// it, and walking up through the block of rows that keeps matching that reading finds at least
/// one row that really moved. Identical rows (blank or repeated lines) match both readings and
/// prove nothing; the walk stops at the first row the shift does not explain.
///
/// The walk has no fixed floor (senpi#3669). Rows above `first_changed`, the first row where the
/// frames differ, are unchanged, so the search for the highest changed row above the viewport
/// stops there and costs no more than the rows the frame diff already compared. Above the
/// viewport the unchanged rows between that row and the viewport top match a shift exactly when
/// they repeat with that period, which one Z-array pass over them answers for every shift up to
/// `max_shift`. The search runs once per frame, and only when a shift passes the rows it skips
/// and none of them moved.
pub fn shifted_block_check(
    previous_lines: &[String],
    new_lines: &[String],
    prev_viewport_top: usize,
    first_changed: usize,
    max_shift: usize,
) -> impl Fn(usize) -> bool + '_ {
    let mut unchanged_above: Option<(isize, usize, Vec<usize>)> = None;
    move |shift: usize| -> bool {
        if shift == 0 || shift > prev_viewport_top {
            return false;
        }
        let mut skipped_row_moved = false;
        for row in prev_viewport_top..prev_viewport_top + shift {
            let Some(scrolled) = previous_lines.get(row - shift) else {
                return false;
            };
            if Some(scrolled) != new_lines.get(row) {
                return false;
            }
            if new_lines.get(row) != previous_lines.get(row) {
                skipped_row_moved = true;
            }
        }
        if skipped_row_moved {
            return true;
        }
        if unchanged_above.is_none() {
            let floor = first_changed;
            let mut last_changed: isize = prev_viewport_top as isize - 1;
            while last_changed >= floor as isize
                && new_lines.get(last_changed as usize) == previous_lines.get(last_changed as usize)
            {
                last_changed -= 1;
            }
            if last_changed < floor as isize {
                last_changed = -1;
            }
            let run = (prev_viewport_top as isize - 1 - last_changed) as usize;
            let repeats = upward_repeat_lengths(
                previous_lines,
                prev_viewport_top,
                prev_viewport_top.min(run + max_shift),
            );
            unchanged_above = Some((last_changed, run, repeats));
        }
        let (last_changed, run, repeats) = unchanged_above.as_ref().expect("computed above");
        if *last_changed < shift as isize {
            return false;
        }
        if *run > 0 && repeats.get(shift).copied().unwrap_or(0) < *run {
            return false;
        }
        let lc = *last_changed as usize;
        new_lines.get(lc) == previous_lines.get(lc - shift)
    }
}

/// Backward-compatible alias: the pre-#3669 bounded walk now delegates to the
/// unbounded `shifted_block_check` with no first-changed floor.
pub fn shifted_block_moved(
    previous_lines: &[String],
    new_lines: &[String],
    prev_viewport_top: usize,
    shift: usize,
    _height: usize,
) -> bool {
    shifted_block_check(previous_lines, new_lines, prev_viewport_top, 0, shift)(shift)
}

fn shared_prefix_length(left: &str, right: &str) -> usize {
    let mut length = 0;
    for (a, b) in left.chars().zip(right.chars()) {
        if a != b {
            break;
        }
        length += a.len_utf8();
    }
    length
}

/// How far the last frame's visible rows moved up across `prev_viewport_top` in the new frame
/// (senpi#3669).
///
/// A re-layout that shortens rows above the viewport (a wrapped table cell unwrapping as its
/// column widens) while the frame grows below puts the old top rows above the viewport. A repaint
/// from the old viewport top then overwrites their screen rows, so they are in neither the
/// scrollback nor the screen until the catch-up replay.
///
/// Re-laid rows are new strings, so exact matches cannot follow them. A re-laid row keeps its
/// leading content (its label, its first cell) and changes later (padding, column widths), so
/// each offset is scored by the prefix every changed old visible row shares with the new row at
/// that offset. Rows unchanged in place are not at risk and are not scored. An upward offset
/// counts only when it scores strictly higher than staying in place, so an in-place re-layout
/// (the #2836 streamed table) keeps its start and adds no copies, and rows that look alike
/// everywhere tie and stay in place.
pub fn moved_above_viewport(
    previous_lines: &[String],
    new_lines: &[String],
    prev_viewport_top: usize,
    height: usize,
) -> usize {
    if new_lines.get(prev_viewport_top) == previous_lines.get(prev_viewport_top) {
        return 0;
    }
    let changed_rows: Vec<usize> = (prev_viewport_top..prev_viewport_top + height)
        .filter(|&row| {
            previous_lines
                .get(row)
                .is_some_and(|previous| Some(previous) != new_lines.get(row))
        })
        .collect();
    let resemblance_at = |up: usize| -> usize {
        changed_rows
            .iter()
            .map(|&row| {
                shared_prefix_length(
                    previous_lines.get(row).map(String::as_str).unwrap_or(""),
                    new_lines
                        .get(row.saturating_sub(up))
                        .map(String::as_str)
                        .unwrap_or(""),
                )
            })
            .sum()
    };
    let mut best = 0usize;
    let mut best_resemblance = resemblance_at(0);
    for up in 1..=height.min(prev_viewport_top) {
        let resemblance = resemblance_at(up);
        if resemblance > best_resemblance {
            best = up;
            best_resemblance = resemblance;
        }
    }
    best
}

/// How far the last frame's visible rows moved up across `prev_viewport_top` in the new frame
/// (senpi#3669).
///
/// A re-layout that shortens rows above the viewport (a wrapped table cell unwrapping as its
/// column widens) while the frame grows below puts the old top rows above the viewport. A repaint
/// from the old viewport top then overwrites their screen rows, so they are in neither the
/// scrollback nor the screen until the catch-up replay.
///
/// Re-laid rows are new strings, so exact matches cannot follow them. A re-laid row keeps its
/// leading content (its label, its first cell) and changes later (padding, column widths), so
/// each offset is scored by the prefix every changed old visible row shares with the new row at
/// that offset. Rows unchanged in place are not at risk and are not scored. An upward offset
/// counts only when it scores strictly higher than staying in place, so an in-place re-layout
/// (the #2836 streamed table) keeps its start and adds no copies, and rows that look alike
/// everywhere tie and stay in place.
pub fn moved_above_viewport(
    previous_lines: &[String],
    new_lines: &[String],
    prev_viewport_top: usize,
    height: usize,
) -> usize {
    moved_above_viewport_bounded(
        previous_lines,
        new_lines,
        prev_viewport_top,
        height,
        usize::MAX,
    )
}

/// Row 46 bound: a row that moved up across the viewport top lands on a row above it that changed;
/// an unchanged row there is still the scrollback copy of itself, so an offset reaching it would
/// push that row into the scrollback again. The search stops at the first unchanged row above.
pub fn moved_above_viewport_bounded(
    previous_lines: &[String],
    new_lines: &[String],
    prev_viewport_top: usize,
    height: usize,
    _bound: usize,
) -> usize {
    if new_lines.get(prev_viewport_top) == previous_lines.get(prev_viewport_top) {
        return 0;
    }
    let changed_rows: Vec<usize> = (prev_viewport_top..prev_viewport_top + height)
        .filter(|&row| {
            previous_lines
                .get(row)
                .is_some_and(|previous| Some(previous) != new_lines.get(row))
        })
        .collect();
    let resemblance_at = |up: usize| -> usize {
        changed_rows
            .iter()
            .map(|&row| {
                shared_prefix_length(
                    previous_lines.get(row).map(String::as_str).unwrap_or(""),
                    new_lines
                        .get(row.saturating_sub(up))
                        .map(String::as_str)
                        .unwrap_or(""),
                )
            })
            .sum()
    };
    let mut changed_above = 0usize;
    while changed_above < height.min(prev_viewport_top)
        && new_lines.get(prev_viewport_top - 1 - changed_above)
            != previous_lines.get(prev_viewport_top - 1 - changed_above)
    {
        changed_above += 1;
    }
    let mut best = 0usize;
    let mut best_resemblance = resemblance_at(0);
    for up in 1..=changed_above {
        let resemblance = resemblance_at(up);
        if resemblance > best_resemblance {
            best = up;
            best_resemblance = resemblance;
        }
    }
    best
}

/// How far the last frame's visible rows moved down in the new frame because rows were inserted
/// above them (senpi#3649).
///
/// A held repaint writes the frame from a start row and lets the rows above the screen scroll into
/// the terminal's scrollback. Rows that sat above the old viewport are already there, so after an
/// insertion above the viewport (a live tool card growing over a tall /btw panel, senpi#3649) the
/// repaint must start where the old viewport's rows went, or every frame pushes another copy of
/// them.
///
/// A shift counts only when the rows it would skip are exactly the rows already in the scrollback
/// right above the old viewport, the contiguous block of rows above the viewport that matches the
/// shift holds at least one row that really moved (identical rows, such as blank or repeated
/// lines, match both readings and prove nothing), and most of the old visible rows reappear at it.
/// A majority alone is not enough: a tall stable live area matches at any offset after an append,
/// while rows re-laid out in place (a streamed table, #2836) are new rows that must still scroll
/// into the scrollback, so the start stays at the old viewport top.
pub fn inserted_above_viewport(
    previous_lines: &[String],
    new_lines: &[String],
    prev_viewport_top: usize,
    height: usize,
    line_count_delta: isize,
    first_changed: usize,
) -> usize {
    if line_count_delta <= 0 {
        return 0;
    }
    let visible_matches_at = |shift: usize| -> usize {
        (0..height)
            .filter(|row| {
                previous_lines
                    .get(prev_viewport_top + row)
                    .is_some_and(|previous| {
                        Some(previous) == new_lines.get(prev_viewport_top + shift + row)
                    })
            })
            .count()
    };
    let max_shift = (line_count_delta as usize).min(prev_viewport_top);
    let shifted_block_moved = shifted_block_check(
        previous_lines,
        new_lines,
        prev_viewport_top,
        first_changed,
        max_shift,
    );
    let mut best = 0usize;
    let mut best_matches = visible_matches_at(0);
    for shift in 1..=max_shift {
        if !shifted_block_moved(shift) {
            continue;
        }
        let matches = visible_matches_at(shift);
        if matches > best_matches {
            best = shift;
            best_matches = matches;
        }
    }
    if best_matches * 2 > height { best } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn detects_rows_inserted_above_the_viewport() {
        let previous = lines(&["a", "b", "c", "d", "e"]);
        let next = lines(&["a", "b", "X", "c", "d", "e"]);
        assert!(shifted_block_moved(&previous, &next, 3, 1, 2));
        assert_eq!(inserted_above_viewport(&previous, &next, 3, 2, 1, 2), 1);
    }

    #[test]
    fn identical_rows_prove_nothing() {
        let previous = lines(&["a", "a", "a", "a"]);
        let next = lines(&["a", "a", "a", "a", "a"]);
        assert!(!shifted_block_moved(&previous, &next, 2, 1, 2));
    }

    #[test]
    fn an_append_below_keeps_the_start() {
        let previous = lines(&["a", "b", "c", "d"]);
        let next = lines(&["a", "b", "c", "d", "e"]);
        assert_eq!(inserted_above_viewport(&previous, &next, 2, 2, 1, 3), 0);
    }

    #[test]
    fn moved_above_counts_upward_relayout_only() {
        let previous = lines(&["card header 0", "row 0 wwwwww", "row 1 wwwwww", "live"]);
        let next = lines(&["card header 1", "row 0 wwwwwww", "row 1 wwwwwww", "live"]);
        assert_eq!(moved_above_viewport(&previous, &next, 1, 3), 0);
    }
}
