//! Rendering of monitor wakes: one event body, a monitor's group header, and the size of a
//! monitor's share of a wake, so the notifier can fill a wake by whole monitors without clipping.
//! Lengths are UTF-16 code units, matching the upstream string lengths.
use crate::monitor_registry::MonitorEvent;

pub const SYSTEM_REMINDER_OPEN: &str = "<system-reminder>";
pub const SYSTEM_REMINDER_CLOSE: &str = "</system-reminder>";
/// The longest gap a paced wake can name: the slowest persistent-watch pace, one wake an hour.
pub const PACED_WAKE_MAX_GAP_MS: f64 = 3_600_000.0;

/// What a paced wake tells the model it will hear next.
pub fn paced_wake_notice(next_gap_ms: f64) -> String {
    format!(
        "Monitor updates are paced while you only watch: the next one comes no sooner than {}s from now and carries every line matched meanwhile (lines over the batch cap go to the overflow file or stay in bash_output). An exit summary still arrives at once, your next tool call or message restores the normal pace, and kill_bash stops a watch you no longer need.",
        (next_gap_ms / 1000.0).ceil() as u64
    )
}

pub fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn identity(event: &MonitorEvent) -> (&str, &str) {
    match event {
        MonitorEvent::Line {
            id, description, ..
        }
        | MonitorEvent::Summary {
            id, description, ..
        } => (id, description),
    }
}

pub fn event_body(event: &MonitorEvent) -> String {
    let text = match event {
        MonitorEvent::Line { line, .. } => line,
        MonitorEvent::Summary { summary, .. } => summary,
    };
    let sanitized = crate::output_format::sanitize_terminal_output(text);
    let mut result = String::new();
    let mut newline = false;
    for ch in sanitized.chars() {
        if matches!(ch, '\r' | '\n') {
            if !newline {
                result.push(' ');
            }
            newline = true;
        } else {
            result.push(ch);
            newline = false;
        }
    }
    result.trim_end().to_owned()
}

pub fn rendered_length(event: &MonitorEvent) -> usize {
    utf16_len(&format!(
        "{}{}",
        group_header(identity(event).1),
        event_body(event)
    ))
}

fn group_header(description: &str) -> String {
    format!("Monitor event({description}): ")
}

/// Characters one monitor adds to a wake: its group, its overflow notice, and their separators.
pub fn monitor_share_chars(events: &[MonitorEvent], notice: &str) -> usize {
    let group = events.first().map_or(0, |first| {
        utf16_len(&group_header(identity(first).1))
            + events
                .iter()
                .map(|event| utf16_len(&event_body(event)) + 1)
                .sum::<usize>()
    });
    group
        + if notice.is_empty() {
            0
        } else {
            utf16_len(notice) + 1
        }
}

fn take_units(text: &str, max_chars: usize) -> String {
    String::from_utf16_lossy(&text.encode_utf16().take(max_chars).collect::<Vec<_>>())
}

fn format_events(events: &[MonitorEvent]) -> String {
    let mut groups: Vec<(&str, &str, Vec<String>)> = vec![];
    for event in events {
        let (id, description) = identity(event);
        let body = event_body(event);
        if let Some((_, _, bodies)) = groups.iter_mut().find(|(own, _, _)| *own == id) {
            bodies.push(body);
        } else {
            groups.push((id, description, vec![body]));
        }
    }
    groups
        .into_iter()
        .map(|(_, description, bodies)| {
            format!("{}{}", group_header(description), bodies.join("\n"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub struct BuiltWakeMessage {
    pub content: String,
    /// Event and notice text removed by shortening. The pace notice is instruction, not wake text, so it is not stored here.
    pub full_wake_text: Option<String>,
}

/// One wake message. A single summary or overflow notice can exceed a whole wake: the full text is preserved
/// in the session message details and any pause instruction stays visible within the same budget.
pub fn build_wake_message(
    events: &[MonitorEvent],
    notices: &[String],
    pace_notice: &str,
    max_chars: usize,
) -> BuiltWakeMessage {
    let events_text = format_events(events);
    let mut parts: Vec<&str> = vec![events_text.as_str()];
    parts.extend(notices.iter().map(String::as_str));
    let full_wake_text = parts
        .iter()
        .filter(|part| !part.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("\n");
    let pause = if !pace_notice.is_empty() && !full_wake_text.is_empty() {
        format!("\n{pace_notice}")
    } else {
        pace_notice.to_owned()
    };
    let fixed =
        utf16_len(SYSTEM_REMINDER_OPEN) + utf16_len(SYSTEM_REMINDER_CLOSE) + utf16_len(&pause);
    if utf16_len(&full_wake_text) <= max_chars.saturating_sub(fixed) {
        return BuiltWakeMessage {
            content: format!(
                "{SYSTEM_REMINDER_OPEN}{full_wake_text}{pause}{SYSTEM_REMINDER_CLOSE}"
            ),
            full_wake_text: None,
        };
    }
    let marker = "\n[Shortened; full text in session message details.fullWakeText.]";
    let notices_text = notices
        .iter()
        .map(String::as_str)
        .filter(|notice| !notice.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let notices_suffix = if notices_text.is_empty() {
        String::new()
    } else {
        format!("\n{notices_text}")
    };
    let reserved = fixed + utf16_len(marker) + utf16_len(&notices_suffix);
    let (body, suffix) = if reserved <= max_chars {
        (events_text.as_str(), notices_suffix.as_str())
    } else {
        (full_wake_text.as_str(), "")
    };
    let overhead = fixed + utf16_len(marker) + utf16_len(suffix);
    if overhead > max_chars {
        let wrapper = utf16_len(SYSTEM_REMINDER_OPEN) + utf16_len(SYSTEM_REMINDER_CLOSE);
        let content = if wrapper + utf16_len(&pause) <= max_chars {
            format!("{SYSTEM_REMINDER_OPEN}{pause}{SYSTEM_REMINDER_CLOSE}")
        } else {
            format!("{SYSTEM_REMINDER_OPEN}{SYSTEM_REMINDER_CLOSE}")
        };
        return BuiltWakeMessage {
            content,
            full_wake_text: Some(full_wake_text),
        };
    }
    let available = max_chars - overhead;
    let prefix = take_units(body, available);
    BuiltWakeMessage {
        content: format!(
            "{SYSTEM_REMINDER_OPEN}{prefix}{marker}{suffix}{pause}{SYSTEM_REMINDER_CLOSE}"
        ),
        full_wake_text: Some(full_wake_text),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn line(id: &str, description: &str, text: &str) -> MonitorEvent {
        MonitorEvent::Line {
            id: id.to_owned(),
            description: description.to_owned(),
            line: text.to_owned(),
            human_input: false,
        }
    }

    #[test]
    fn groups_by_monitor_and_sanitizes_newlines() {
        let events = vec![
            line("b1", "one", "first\r\nsecond\n"),
            line("b2", "two", "other"),
            MonitorEvent::Summary {
                id: "b1".to_owned(),
                description: "one".to_owned(),
                summary: "watcher completed".to_owned(),
            },
        ];
        assert_eq!(
            build_wake_message(&events, &[], "", 4096).content,
            "<system-reminder>Monitor event(one): first second\nwatcher completed\nMonitor event(two): other</system-reminder>"
        );
    }

    #[test]
    fn share_chars_match_the_rendered_group_and_notice() {
        let events = vec![line("b1", "one", "abc"), line("b1", "one", "de")];
        let notice = "[2 more]";
        let message = build_wake_message(&events, &[notice.to_owned()], "", 4096).content;
        let wrapper = utf16_len(SYSTEM_REMINDER_OPEN) + utf16_len(SYSTEM_REMINDER_CLOSE);
        assert_eq!(
            utf16_len(&message),
            wrapper + monitor_share_chars(&events, notice) - 1
        );
        assert_eq!(
            rendered_length(&events[0]),
            utf16_len("Monitor event(one): abc")
        );
    }

    /// `fit_wake` reserves the notice of the longest gap; no paced gap renders a longer one.
    #[test]
    fn the_max_gap_notice_bounds_every_paced_notice() {
        let reserve = utf16_len(&paced_wake_notice(PACED_WAKE_MAX_GAP_MS));
        for gap in [1.0, 10_000.0, 300_000.0, PACED_WAKE_MAX_GAP_MS] {
            assert!(utf16_len(&paced_wake_notice(gap)) <= reserve);
        }
    }

    #[test]
    fn notices_and_pace_notice_survive_last_resort_clip() {
        let events = vec![line("b1", "one", &"x".repeat(500))];
        let built = build_wake_message(&events, &["[3 more]".to_owned()], "paced", 150);
        assert_eq!(utf16_len(&built.content), 150);
        assert!(
            built
                .content
                .contains("[Shortened; full text in session message details.fullWakeText.]")
        );
        assert!(built.content.ends_with("paced</system-reminder>"));
        assert!(built.content.contains("[3 more]"));
    }

    #[test]
    fn a_budget_below_the_fixed_parts_never_overflows_and_keeps_the_full_text() {
        let events = vec![line("b1", "one", &"x".repeat(500))];
        let built = build_wake_message(&events, &["[3 more]".to_owned()], "paced", 100);
        assert!(
            built
                .full_wake_text
                .as_deref()
                .unwrap_or_default()
                .contains("[3 more]")
        );
        assert!(utf16_len(&built.content) <= 100);
        assert!(
            built
                .full_wake_text
                .as_deref()
                .unwrap_or_default()
                .contains("[3 more]")
        );
    }
}
