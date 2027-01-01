//! Accept old strings and new definitions in the same session. Keep debugger
//! state (values, expansion, adapter handles) out of the persisted model.
use super::{MAX_WATCHES, WatchEntry};
use serde::de::{Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::Value;
use std::{collections::HashSet, fmt};

/// Return a replacement only if sanitising the definitions changed something.
/// The common save path never copies the expression text.
pub(super) fn clean(input: &[WatchEntry]) -> Option<Vec<WatchEntry>> {
    normalized(input, WatchEntry::new_id)
}

fn normalized(input: &[WatchEntry], mut fresh: impl FnMut() -> String) -> Option<Vec<WatchEntry>> {
    let mut reserved = HashSet::new();
    let mut kept = Vec::new();
    for w in input
        .iter()
        .filter(|w| WatchEntry::valid_name(&w.name))
        .take(MAX_WATCHES)
    {
        let unique = WatchEntry::valid_id(&w.id) && reserved.insert(w.id.clone());
        kept.push((w, unique));
    }
    if kept.len() == input.len() && kept.iter().all(|(_, unique)| *unique) {
        return None;
    }
    // Reserve the first valid occurrence of every id before minting any
    // replacements, including ids belonging to rows later in the file.
    Some(
        kept.into_iter()
            .map(|(w, unique)| {
                if unique {
                    return w.clone();
                }
                let id = loop {
                    let id = fresh();
                    if reserved.insert(id.clone()) {
                        break id;
                    }
                };
                WatchEntry {
                    id,
                    name: w.name.clone(),
                }
            })
            .collect(),
    )
}

fn entry(value: Value) -> Option<WatchEntry> {
    match value {
        Value::String(name) if WatchEntry::valid_name(&name) => Some(WatchEntry {
            id: String::new(),
            // The old format trimmed expressions after checking the byte cap.
            name: name.trim().to_owned(),
        }),
        Value::Object(mut obj) => {
            let Value::String(name) = obj.remove("name")? else {
                return None;
            };
            if !WatchEntry::valid_name(&name) {
                return None;
            }
            let id = match obj.remove("id") {
                Some(Value::String(id)) if WatchEntry::valid_id(&id) => id,
                _ => String::new(),
            };
            Some(WatchEntry { id, name })
        }
        _ => None,
    }
}

pub(super) fn read<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<WatchEntry>, D::Error> {
    struct Watches;
    impl<'de> Visitor<'de> for Watches {
        type Value = Vec<WatchEntry>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a list of watch definitions")
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut watches = Vec::new();
            while watches.len() < MAX_WATCHES {
                let Some(value) = seq.next_element::<Value>()? else {
                    break;
                };
                if let Some(watch) = entry(value) {
                    watches.push(watch);
                }
            }
            if watches.len() == MAX_WATCHES {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
            }
            Ok(clean(&watches).unwrap_or(watches))
        }

        // A malformed optional field should never discard the workspace.
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
            Ok(vec![])
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(vec![])
        }
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(vec![])
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(vec![])
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(vec![])
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(vec![])
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(vec![])
        }
    }
    d.deserialize_any(Watches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Session, Store, WATCH_BYTES};
    use serde_json::json;
    use std::fs;

    fn watch(id: &str, name: &str) -> WatchEntry {
        WatchEntry {
            id: id.into(),
            name: name.into(),
        }
    }

    #[test]
    fn repairs_cannot_claim_a_later_explicit_id() {
        let mut ids = ["later", "new-a", "later", "new-a", "new-b"].into_iter();
        let repaired = normalized(
            &[
                watch("bad\nid", "same"),
                watch("id", "same"),
                watch("id", "duplicate"),
                watch("later", "last"),
            ],
            || ids.next().unwrap().into(),
        )
        .unwrap();
        assert_eq!(
            repaired,
            [
                watch("new-a", "same"),
                watch("id", "same"),
                watch("new-b", "duplicate"),
                watch("later", "last")
            ]
        );
        assert!(clean(&repaired).is_none());
    }

    #[test]
    fn mixed_legacy_objects_keep_identity_order_and_only_persist_definitions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = Store::at(root.to_owned());
        let path = store.file(root);
        let initial = json!({
            "root":root, "outline_open":true, "active":"example.rs",
            "watch_expressions":[
                "  value ", null, 123, false, [], {}, {"name":45}, {"id":"a","name":"\0"},
                {"id":"a","name":"value","value":"secret","variablesReference":123},
                {"name":"value","id":"a"}, {"name":"  value  "},
                {"name":"field\n\t+ value","id":"bad\u{1}id"},
                {"name":"tail","id":42}, {"name":"next","id":"q".repeat(129)},
                {"id":"A-b._0","name":"尾"}, {"name":" \t "}, {"name":"界".repeat(WATCH_BYTES / 3 + 1)}
            ],
            "breakpoints_muted":true
        });
        fs::write(&path, serde_json::to_vec(&initial).unwrap()).unwrap();
        let state = store.load(root).unwrap();
        let entries = &state.watch_expressions;
        assert_eq!(
            entries.iter().map(|w| w.name.as_str()).collect::<Vec<_>>(),
            [
                "value",
                "value",
                "value",
                "  value  ",
                "field\n\t+ value",
                "tail",
                "next",
                "尾"
            ]
        );
        assert_eq!(entries[1].id, "a");
        assert_eq!(entries[7].id, "A-b._0");
        assert!(entries.iter().all(|w| WatchEntry::valid_id(&w.id)));
        assert_eq!(
            entries.iter().map(|w| &w.id).collect::<HashSet<_>>().len(),
            entries.len()
        );
        assert!(state.outline_open && state.breakpoints_muted);
        assert_eq!(
            state.active.as_deref(),
            Some(std::path::Path::new("example.rs"))
        );
        store.save(&state).unwrap();
        let disk: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        for (value, expected) in disk["watch_expressions"]
            .as_array()
            .unwrap()
            .iter()
            .zip(entries)
        {
            assert_eq!(*value, json!({"id":expected.id,"name":expected.name}));
        }
        assert_eq!(store.load(root).unwrap(), state);
        assert_eq!(store.recent(), [root.to_owned()]);
    }

    #[test]
    fn saving_repairs_invalid_ids_and_drops_whole_invalid_names() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = Store::at(root.to_owned());
        let accepted = "界".repeat(WATCH_BYTES / 3) + "x";
        let mut state = Session {
            root: root.to_owned(),
            watch_expressions: vec![
                watch("ok", "a\0bad"),
                watch("ok", " "),
                watch("ok", &(accepted.clone() + "!")),
                watch("ok", &accepted),
                watch("ok", " field "),
                watch("bad id", "field"),
            ],
            ..Default::default()
        };
        state
            .watch_expressions
            .extend((0..MAX_WATCHES).map(|i| watch(&format!("watch-{i}"), "field")));
        store.save(&state).unwrap();
        let bytes = fs::read(store.file(root)).unwrap();
        let disk: Value = serde_json::from_slice(&bytes).unwrap();
        let rows = disk["watch_expressions"].as_array().unwrap();
        assert_eq!(rows.len(), MAX_WATCHES);
        assert_eq!(rows[0], json!({"id":"ok","name":accepted}));
        assert_eq!(rows[1]["name"], " field ");
        let loaded = store.load(root).unwrap();
        assert_eq!(disk["watch_expressions"], json!(loaded.watch_expressions));
        assert_eq!(
            loaded.watch_expressions.last().unwrap().id,
            format!("watch-{}", MAX_WATCHES - 4)
        );
    }

    #[test]
    fn escaped_names_and_full_ids_fit_the_exact_remaining_json_budget() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = Store::at(root.to_owned());
        let mut state = Session {
            root: root.into(),
            history_refs: Some(vec![String::new()]),
            watch_expressions: vec![watch(&"i".repeat(128), "\"\\\t\r\n\u{7}☀")],
            ..Default::default()
        };
        let room = crate::SESSION_BYTES as usize - serde_json::to_vec(&state).unwrap().len();
        state.history_refs.as_mut().unwrap()[0] = "x".repeat(room);
        state.watch_expressions.push(watch("extra", "a\nb"));
        store.save(&state).unwrap();
        assert_eq!(
            fs::metadata(store.file(root)).unwrap().len(),
            crate::SESSION_BYTES
        );
        let loaded = store.load(root).unwrap();
        assert_eq!(loaded.watch_expressions, state.watch_expressions[..1]);
        assert_eq!(loaded.history_refs, state.history_refs);
    }

    #[test]
    fn wrong_field_type_does_not_invalidate_the_session() {
        for value in [
            Value::Null,
            json!(true),
            json!(1),
            json!(-1),
            json!(1.5),
            json!("x"),
            json!({"v":[]}),
        ] {
            let session: Session =
                serde_json::from_value(json!({"watch_expressions":value, "right":true})).unwrap();
            assert!(session.watch_expressions.is_empty() && session.right);
        }
    }
}
