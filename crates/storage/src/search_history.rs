//! Per-workspace search inputs, oldest first. No file contents or result rows.
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, io};

const LIMIT: usize = 100;
const MAX_ENTRY: usize = 4096;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchHistory {
    pub search: Vec<String>,
    pub replace: Vec<String>,
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

fn valid(value: &str) -> bool {
    !value.is_empty() && value.len() <= MAX_ENTRY && !value.contains('\0')
}

impl SearchHistory {
    fn fields(&mut self) -> [&mut Vec<String>; 4] {
        [
            &mut self.search,
            &mut self.replace,
            &mut self.include,
            &mut self.exclude,
        ]
    }

    pub fn record(entries: &mut Vec<String>, value: &str) -> bool {
        if !valid(value) || entries.last().is_some_and(|s| s == value) {
            return false;
        }
        entries.retain(|v| v != value);
        entries.push(value.to_owned());
        entries.drain(..entries.len().saturating_sub(LIMIT));
        true
    }

    pub(super) fn is_empty(&self) -> bool {
        self.search.is_empty()
            && self.include.is_empty()
            && self.exclude.is_empty()
            && self.replace.is_empty()
    }
    pub(super) fn clean(&mut self) {
        for values in self.fields() {
            let mut seen = HashSet::new();
            values.reverse();
            values.retain(|v| valid(v) && seen.len() < LIMIT && seen.insert(v.clone()));
            values.reverse();
        }
    }
    pub(super) fn reduce_by(&mut self, mut bytes: u64) -> io::Result<()> {
        while bytes > 0 && !self.is_empty() {
            for field in self.fields() {
                if !field.is_empty() {
                    let removed = field.remove(0);
                    bytes = bytes.saturating_sub(
                        serde_json::to_vec(&removed)?.len() as u64 + u64::from(!field.is_empty()),
                    );
                    if bytes == 0 {
                        break;
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn queries_keep_exact_spaces_recent_order_and_escape_budget() {
        let mut history = SearchHistory::default();
        for n in 0..105 {
            SearchHistory::record(&mut history.search, &n.to_string());
        }
        assert_eq!(history.search.len(), 100);
        assert_eq!(history.search[0], "5");
        history.include = vec![
            "src".into(),
            "  ".into(),
            "src".into(),
            "\0".into(),
            "a".repeat(4097),
        ];
        history.clean();
        assert_eq!(history.include, ["  ", "src"]);
        assert!(!SearchHistory::record(&mut history.include, "src"));
        assert!(SearchHistory::record(&mut history.include, "  "));
        assert_eq!(history.include, ["src", "  "]);
        let original = serde_json::to_vec(&history).unwrap().len();
        history.reduce_by(32).unwrap();
        assert!(serde_json::to_vec(&history).unwrap().len() <= original - 32);
        assert_eq!(history.search.last().unwrap(), "104");
    }
}
