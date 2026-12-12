//! Port of `ttsr/detectors/collapse-novelty.ts` (omo#12213).
use super::repetitive_turns::normalize_turn_text;
use std::collections::{HashSet, VecDeque};

pub const NOVELTY_MEMORY_MAX: usize = 1024;

/// Remembers the paragraphs one message has already written, compared after `normalize_turn_text` (case,
/// whitespace, digit and hex runs folded), so a counter is not new content but a recipient name is (omo#12213).
#[derive(Default)]
pub struct ParagraphNovelty {
    seen: HashSet<String>,
    order: VecDeque<String>,
}

impl ParagraphNovelty {
    /// Whether `text` is a paragraph this message has not written before; it is remembered either way.
    pub fn observe(&mut self, text: &str) -> bool {
        let key = normalize_turn_text(text);
        if key.is_empty() || self.seen.contains(&key) {
            return false;
        }
        self.seen.insert(key.clone());
        self.order.push_back(key);
        if self.seen.len() > NOVELTY_MEMORY_MAX
            && let Some(oldest) = self.order.pop_front()
        {
            self.seen.remove(&oldest);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_counter_is_not_new_content_but_a_recipient_is() {
        let mut novelty = ParagraphNovelty::default();
        assert!(novelty.observe("Attempt 1:"));
        assert!(!novelty.observe("Attempt 2:"));
        assert!(!novelty.observe("  ATTEMPT 17:  "));
        assert!(novelty.observe("Reply to Bob:"));
        assert!(!novelty.observe(""));
    }

    fn letters(mut n: usize) -> String {
        let mut word = String::new();
        loop {
            word.push(char::from(b'a' + u8::try_from(n % 26).unwrap_or(0)));
            n /= 26;
            if n == 0 {
                return word;
            }
        }
    }

    #[test]
    fn the_oldest_paragraph_is_forgotten_past_the_memory_cap() {
        let mut novelty = ParagraphNovelty::default();
        for index in 0..=NOVELTY_MEMORY_MAX {
            assert!(novelty.observe(&format!("paragraph {}", letters(index))));
        }
        assert_eq!(novelty.seen.len(), NOVELTY_MEMORY_MAX);
        assert!(novelty.observe("paragraph a"));
    }
}
