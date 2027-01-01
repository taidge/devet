//! Commit messages for one worktree. Only successful submissions enter the history.
const CAPACITY: usize = 100;

#[derive(Clone, Default)]
pub(super) struct Messages {
    // Oldest first, current draft at the end.
    values: Vec<String>,
    cursor: usize,
}

impl Messages {
    // Keep only the latest occurrence, including when the draft itself
    // matches an older message. An empty model has an implicit empty draft.
    fn push(&mut self, value: String) {
        if let Some(i) = self.values.iter().position(|s| s == &value) {
            self.values.remove(i);
        } else if self.values.len() == CAPACITY {
            self.values.remove(0);
        }
        self.values.push(value);
        self.cursor = self.values.len() - 1;
    }

    pub(super) fn submitted(&mut self, message: String, draft: String) {
        self.values.pop();
        if !message.is_empty() {
            self.push(message);
        }
        self.push(draft);
    }

    // Browsing must not overwrite the pending draft. A change to the
    // displayed value starts a new draft, even if it matches another entry.
    fn capture(&mut self, current: &str) {
        let displayed = self.values.get(self.cursor).map_or("", String::as_str);
        if current != displayed {
            self.values.pop();
            self.push(current.to_owned());
        }
    }

    pub(super) fn navigate(&mut self, current: &str, previous: bool) -> Option<String> {
        self.capture(current);
        let next = if previous {
            self.cursor.checked_sub(1)?
        } else {
            self.cursor + 1
        };
        let value = self.values.get(next)?.clone();
        self.cursor = next;
        Some(value)
    }

    pub(super) fn restore(mut values: Vec<String>) -> Self {
        let mut history = Self::default();
        if let Some(draft) = values.pop() {
            for message in values {
                if !message.is_empty() {
                    history.push(message);
                }
            }
            history.push(draft);
        }
        history
    }

    pub(super) fn snapshot(&self, current: &str) -> Vec<String> {
        let mut saved = self.clone();
        saved.capture(current);
        if saved.values.len() == 1 && saved.draft().is_empty() {
            return Vec::new();
        }
        saved.values
    }

    pub(super) fn draft(&self) -> &str {
        self.values.last().map_or("", String::as_str)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restore(values: &[&str]) -> Messages {
        Messages::restore(values.iter().map(|s| s.to_string()).collect())
    }

    #[test]
    fn no_history_preserves_unsent_text_and_stops_at_both_edges() {
        let mut h = Messages::default();
        assert!(h.snapshot("").is_empty());
        assert!(restore(&[""]).snapshot("").is_empty());
        assert_eq!(h.navigate("", false), None);
        assert_eq!(h.navigate("草稿", true), None);
        assert_eq!(h.navigate("草稿", false), None);
        assert_eq!(h.draft(), "草稿");
        assert_eq!(h.snapshot("草稿"), ["草稿"]);
        assert!(h.snapshot("").is_empty());
    }

    #[test]
    fn browsing_and_saving_return_to_the_exact_multiline_draft() {
        let mut h = restore(&["初稿", "🦀 fix", ""]);
        let draft = "  🚚 迁移\r\n\r\n细节 e\u{301}  \n";
        assert_eq!(h.navigate(draft, true).as_deref(), Some("🦀 fix"));
        assert_eq!(h.navigate("🦀 fix", true).as_deref(), Some("初稿"));
        assert_eq!(h.navigate("初稿", true), None);
        let saved = h.snapshot("初稿");
        assert_eq!(saved, ["初稿", "🦀 fix", draft]);
        assert_eq!(Messages::restore(saved).draft(), draft);
        assert_eq!(h.navigate("初稿", false).as_deref(), Some("🦀 fix"));
        assert_eq!(h.navigate("🦀 fix", false).as_deref(), Some(draft));
        assert_eq!(h.navigate(draft, false), None);
    }

    #[test]
    fn editing_a_recalled_value_starts_a_new_draft_without_submitting_it() {
        let mut h = restore(&["first", "last", "draft"]);
        assert_eq!(h.navigate("draft", true).as_deref(), Some("last"));
        assert_eq!(h.navigate("last", true).as_deref(), Some("first"));
        assert_eq!(h.snapshot("edited"), ["first", "last", "edited"]);
        assert_eq!(h.draft(), "draft");
        assert_eq!(h.navigate("edited", true).as_deref(), Some("last"));
        assert_eq!(h.navigate("last", false).as_deref(), Some("edited"));
        assert_eq!(h.navigate("edited", true).as_deref(), Some("last"));
        assert_eq!(h.navigate("changed", false), None);
        assert_eq!(h.draft(), "changed");
        h.submitted("changed".into(), "next".into());
        assert_eq!(h.snapshot("next"), ["first", "last", "changed", "next"]);
    }

    #[test]
    fn duplicate_submissions_and_drafts_keep_the_latest_occurrence() {
        let mut h = restore(&["a", "b", "a", "c", "draft"]);
        assert_eq!(h.snapshot("draft"), ["b", "a", "c", "draft"]);
        assert_eq!(h.navigate("draft", true).as_deref(), Some("c"));
        h.submitted("b".into(), String::new());
        h.submitted("b".into(), String::new());
        assert_eq!(h.snapshot(""), ["a", "c", "b", ""]);
        assert_eq!(h.navigate("b", true).as_deref(), Some("c"));
        assert_eq!(h.snapshot("c"), ["a", "c", "b"]);
        assert_eq!(h.navigate("a", true).as_deref(), Some("c"));
        assert_eq!(h.snapshot("c"), ["c", "a"]);
    }

    #[test]
    fn capacity_includes_the_draft_on_restore_and_submission() {
        let mut h = Messages::restore((0..130).map(|n| n.to_string()).collect());
        let saved = h.snapshot("129");
        assert_eq!(saved.len(), 100);
        assert_eq!(saved[0], "30");
        h.submitted("129".into(), String::new());
        let saved = h.snapshot("");
        assert_eq!(saved.len(), 100);
        assert_eq!(saved[0], "31");
        assert_eq!(saved[98], "129");
        assert_eq!(saved[99], "");
        assert_eq!(h.navigate("", true).as_deref(), Some("129"));
    }
}
