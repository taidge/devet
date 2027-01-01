//! Durable Watch definitions shared by storage and DAP. Live inspection
//! handles, results and adapter references never belong in this model.
use serde::{Deserialize, Serialize};

pub const MAX_WATCHES: usize = 128;
pub const WATCH_BYTES: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct WatchEntry {
    #[serde(default)]
    pub id: String,
    pub name: String,
}

impl WatchEntry {
    pub fn new(name: String) -> Self {
        Self {
            id: Self::new_id(),
            name,
        }
    }

    pub fn new_id() -> String {
        uuid::Uuid::new_v4().to_string()
    }

    pub fn valid_id(id: &str) -> bool {
        (1..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    }

    pub fn valid_name(name: &str) -> bool {
        name.len() <= WATCH_BYTES && !name.contains('\0') && !name.trim().is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_are_independent_of_name_and_never_part_of_it() {
        let mut first = WatchEntry::new("query()".into());
        let second = WatchEntry::new(first.name.clone());
        assert_ne!(first.id, second.id);
        assert!(WatchEntry::valid_id(&first.id));
        assert!(uuid::Uuid::parse_str(&first.id).is_ok());
        let original = first.id.clone();
        first.name = "new_name".into();
        assert_eq!(first.id, original);
        assert_eq!(second.name, "query()");
        for bad in [
            "",
            "id with spaces",
            "#1 · x",
            "invalid\0id",
            &"n".repeat(129),
        ] {
            assert!(!WatchEntry::valid_id(bad));
        }
    }

    #[test]
    fn expression_limit_counts_utf8_bytes_without_changing_contents() {
        let text = "记录".repeat(WATCH_BYTES / 6);
        assert!(WatchEntry::valid_name(&text));
        assert!(!WatchEntry::valid_name(&(text + "记录")));
        assert!(WatchEntry::valid_name("a\n + b"));
        assert!(!WatchEntry::valid_name(" \n "));
        assert!(!WatchEntry::valid_name("a\0b"));
    }
}
