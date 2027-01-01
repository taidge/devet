//! Workspace-local Debug Console **filter** text only. Evaluation history,
//! adapter replies and console output have no representation in this type.
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, io};

const MAX_HISTORY: usize = 100;
const MAX_BYTES: usize = 4096;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ConsoleFilter {
    pub value: String,
    /// Most recently used first. Whitespace and case can affect matching.
    pub history: Vec<String>,
}

fn valid(value: &str) -> bool {
    value.len() <= MAX_BYTES && !value.contains(['\0', '\r', '\n'])
}

impl ConsoleFilter {
    /// An empty or invalid input clears the current filter, preserving history.
    /// Never truncate the user's query into a different filter.
    pub fn record(&mut self, value: &str) {
        self.value.clear();
        if !valid(value) || value.is_empty() {
            return;
        }
        self.value.push_str(value);
        self.history.retain(|entry| entry != value);
        self.history.insert(0, value.to_owned());
        self.history.truncate(MAX_HISTORY);
    }

    pub fn clear(&mut self) {
        self.value.clear();
        self.history.clear();
    }

    pub(super) fn is_empty(&self) -> bool {
        self.value.is_empty() && self.history.is_empty()
    }

    pub(super) fn cleaned(&self) -> Self {
        let mut seen = HashSet::new();
        let history = self
            .history
            .iter()
            .filter(|s| !s.is_empty() && valid(s) && seen.insert(s.as_str()))
            .take(MAX_HISTORY)
            .cloned()
            .collect();
        Self {
            value: if valid(&self.value) {
                self.value.clone()
            } else {
                String::new()
            },
            history,
        }
    }

    pub(super) fn reduce_by(&mut self, mut excess: u64) -> io::Result<()> {
        // Count the escaped JSON bytes, including quotes and the separating
        // comma. A short raw string may be considerably larger on disk.
        while let Some(oldest) = self.history.pop() {
            let removed =
                serde_json::to_vec(&oldest)?.len() as u64 + u64::from(!self.history.is_empty());
            if removed >= excess {
                return Ok(());
            }
            excess -= removed;
        }
        self.value.clear();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SESSION_BYTES, Session, Store};
    use std::fs;

    #[test]
    fn newest_first_distinct_queries_preserve_exact_text_and_clear_independently() {
        let mut filter = ConsoleFilter::default();
        for i in 0..105 {
            filter.record(&format!("query {i}"));
        }
        assert_eq!(filter.history.len(), 100);
        assert_eq!(filter.history.last().unwrap(), "query 5");
        filter.record("query 15");
        assert_eq!(filter.history.len(), 100);
        assert_eq!(filter.history[0], "query 15");
        assert_eq!(filter.history[1], "query 104");
        filter.record(" QUERY 15 ");
        assert_eq!(filter.value, " QUERY 15 ");
        let saved = filter.history.clone();
        filter.record("");
        assert!(filter.value.is_empty());
        assert_eq!(filter.history, saved);
        filter.clear();
        assert_eq!(filter, ConsoleFilter::default());
    }

    #[test]
    fn invalid_inputs_never_become_truncated_history_entries() {
        let mut filter = ConsoleFilter::default();
        let max = "🦀".repeat(1024);
        filter.record(&max);
        assert_eq!(filter.value, max);
        for bad in ["a\nb", "a\rb", "a\0b", &format!("{max}x")] {
            filter.record(bad);
            assert!(filter.value.is_empty());
            assert_eq!(filter.history, [max.as_str()]);
        }
    }

    #[test]
    fn workspace_sessions_only_restore_their_own_filter_and_tolerate_missing_fields() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().join("sessions"));
        let mut a = Session {
            root: dir.path().join("a/shared"),
            ..Default::default()
        };
        let mut b = Session {
            root: dir.path().join("b/shared"),
            ..Default::default()
        };
        a.console_filter.record("错误, !cache");
        b.console_filter.record("server");
        b.console_filter.record("");
        store.save(&a).unwrap();
        store.save(&b).unwrap();
        assert_eq!(
            store.load(&a.root).unwrap().console_filter,
            a.console_filter
        );
        assert_eq!(
            store.load(&b.root).unwrap().console_filter,
            b.console_filter
        );
        a.console_filter.clear();
        store.save(&a).unwrap();
        let old = fs::read_to_string(store.file(&a.root)).unwrap();
        assert!(!old.contains("console_filter"));
        assert_eq!(
            store.load(&a.root).unwrap().console_filter,
            ConsoleFilter::default()
        );
        assert_eq!(
            store.load(&b.root).unwrap().console_filter,
            b.console_filter
        );
        let partial: Session =
            serde_json::from_str(r#"{"console_filter":{"value":"error"}}"#).unwrap();
        assert!(partial.console_filter.history.is_empty());
        assert_eq!(partial.console_filter.value, "error");
    }

    #[test]
    fn external_and_programmatic_sessions_are_cleaned_before_use_and_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().to_owned());
        let mut history = vec![
            "foo".to_owned(),
            "bad\nline".into(),
            String::new(),
            "foo".into(),
            "bad\0".into(),
            "a".repeat(MAX_BYTES + 1),
        ];
        history.extend((0..120).map(|i| i.to_string()));
        let state = Session {
            root: dir.path().to_owned(),
            console_filter: ConsoleFilter {
                value: "bad\rvalue".into(),
                history,
            },
            ..Default::default()
        };
        let mut raw = serde_json::to_value(&state).unwrap();
        raw["console_filter"]["expressions"] = serde_json::json!(["private-eval"]);
        raw["console_filter"]["output"] = serde_json::json!("private-output");
        let file = store.file(&state.root);
        fs::write(&file, serde_json::to_vec(&raw).unwrap()).unwrap();
        let loaded = store.load(&state.root).unwrap();
        let filter = &loaded.console_filter;
        assert!(filter.value.is_empty());
        assert_eq!(filter.history.len(), 100);
        assert_eq!(filter.history[0], "foo");
        assert_eq!(filter.history[99], "98");
        store.save(&state).unwrap();
        let written: Session = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert_eq!(written, loaded);
        store.save(&loaded).unwrap();
        assert!(!fs::read_to_string(file).unwrap().contains("private-"));
    }

    #[test]
    fn escaped_history_yields_space_to_existing_workspace_data() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().to_owned());
        let mut state = Session {
            root: dir.path().to_owned(),
            history_refs: Some(vec![String::new()]),
            ..Default::default()
        };
        // Fit exactly the active value plus its newest history entry.
        state.console_filter.record("current");
        let available = SESSION_BYTES as usize - serde_json::to_vec(&state).unwrap().len();
        state.history_refs.as_mut().unwrap()[0] = "x".repeat(available);
        state.console_filter.history.push("\\\"".repeat(2048));
        state.console_filter.history.push("older".into());
        store.save(&state).unwrap();
        assert_eq!(
            fs::metadata(store.file(&state.root)).unwrap().len(),
            SESSION_BYTES
        );
        let saved = store.load(&state.root).unwrap();
        assert_eq!(saved.console_filter.value, "current");
        assert_eq!(saved.console_filter.history, ["current"]);
        assert_eq!(saved.history_refs, state.history_refs);
        assert_eq!(state.console_filter.history.len(), 3);
        state.console_filter.record(&"q".repeat(MAX_BYTES));
        store.save(&state).unwrap();
        assert!(store.load(&state.root).unwrap().console_filter.is_empty());
        state.history_refs.as_mut().unwrap()[0].push_str(&"x".repeat(500));
        assert!(store.save(&state).is_err());
        assert_eq!(
            store.load(&state.root).unwrap().history_refs,
            saved.history_refs
        );
    }
}
