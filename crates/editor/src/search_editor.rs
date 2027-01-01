//! Search result operations use the same cursors and undo stack as code.
use super::*;

const MAX_MATCHES: usize = 10_000;

impl Editor {
    pub fn select_search_matches(
        &mut self,
        doc: &Document,
        ranges: &[Range<usize>],
    ) -> Result<(), String> {
        if doc.search_config().is_none() {
            return Err("Not a search editor".into());
        }
        if ranges.is_empty() {
            return Err("No search matches".into());
        }
        if ranges.len() > MAX_MATCHES {
            return Err("Narrow the search to at most 10,000 matches".into());
        }
        let mut cursors = Vec::with_capacity(ranges.len());
        for r in ranges {
            if doc.text.get(r.clone()).is_none()
                || snap(&doc.text, r.start) != r.start
                || snap(&doc.text, r.end) != r.end
            {
                return Err("Search match changed or splits a character".into());
            }
            cursors.push(Cursor::new(r.start, r.end));
        }
        self.cancel_linked();
        self.snippet_cancel();
        self.reset_smart();
        self.whole_word = false;
        let primary = cursors.remove(0);
        self.secondary = cursors;
        self.restore_positions(doc, primary.head, primary.anchor);
        self.resync(doc);
        Ok(())
    }

    pub fn delete_search_blocks(&mut self, doc: &mut Document) -> Result<(), String> {
        if doc.search_config().is_none() {
            return Err("Not a search editor".into());
        }
        let selections: Vec<_> = self.ordered().map(Cursor::range).collect();
        let blocks = devet_search_document::result_blocks(&doc.text, &selections);
        if blocks.is_empty() {
            return Err("Place the cursor in a search result".into());
        }
        let changes = doc.block_deletions(&blocks);
        let mut removed = 0;
        let mut carets = Vec::new();
        for block in blocks {
            let pos = block.start - removed;
            removed += block.len();
            if carets.last().is_none_or(|c: &Cursor| c.head != pos) {
                carets.push(Cursor::new(pos, pos));
            }
        }
        self.cancel_linked();
        self.reset_smart();
        let revision = doc.revision;
        self.replace_disk_lines(doc, revision, changes)?;
        let primary = carets.remove(0);
        self.secondary = carets;
        self.restore_positions(doc, primary.head, primary.anchor);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use devet_search_document::Config;

    fn query(text: &str) -> Config {
        Config {
            query: text.into(),
            ..Default::default()
        }
    }

    #[test]
    fn saved_document_keeps_exact_raw_snapshot_until_save_or_revert() {
        let raw = "\u{feff}# Query: a\r\n# Future: extra\r\n\r\n\u{feff}x:\r\n  1: a\n  2: b\r";
        let mut tabs = Tabs::default();
        let id = tabs.open("my query.code-search".into(), raw.into());
        let doc = &mut tabs.docs[0];
        assert_eq!(doc.title, "Search: my query");
        assert_eq!(doc.text, "\u{feff}x:\n  1: a\n  2: b\n");
        assert!(doc.has_bom());
        assert_eq!(doc.disk_text(), raw);
        assert_eq!(doc.original(), raw);
        assert!(!doc.dirty() && !doc.search_body_changed());
        doc.set_search_config(query("b"));
        assert!(doc.dirty() && !doc.search_body_changed());
        assert_eq!(doc.original(), raw);
        assert!(doc.disk_text().starts_with("\u{feff}# Query: b\r\n\r\n"));
        doc.set_search_config(query("a"));
        assert!(!doc.dirty());
        assert_eq!(doc.disk_text(), raw);
        let revision = doc.revision;
        tabs.search_results(id, "z:\n  4: 猫\n").unwrap();
        let doc = &mut tabs.docs[0];
        assert_eq!(doc.revision, revision + 1);
        assert!(doc.dirty() && !doc.search_body_changed());
        assert_eq!(doc.original(), raw);
        assert_eq!(
            doc.disk_text(),
            "\u{feff}# Query: a\r\n# Future: extra\r\n\r\nz:\r\n  4: 猫\r\n"
        );
        let written = doc.disk_text();
        tabs.saved(id, "saved.code-search".into());
        assert_eq!(tabs.docs[0].original(), written);
        assert!(!tabs.docs[0].dirty());
        tabs.revert(id, raw);
        assert_eq!(tabs.docs[0].original(), raw);
        assert_eq!(tabs.docs[0].search_config(), Some(&query("a")));
    }

    #[test]
    fn malformed_search_files_and_other_extensions_are_plain_text() {
        let mut tabs = Tabs::default();
        for (name, raw) in [
            ("bad.code-search", "\u{feff}# Query: bad\\z\r\n\r\nbody"),
            ("sample.md", "# Query: example\n\nbody"),
        ] {
            let id = tabs.open(name.into(), raw.into());
            assert!(tabs.current().unwrap().search_config().is_none());
            assert_eq!(tabs.current().unwrap().disk_text(), raw);
            assert!(tabs.search_results(id, "discard").is_err());
        }
        let id = tabs.docs[0].id;
        tabs.revert(id, "# Query: valid\n\nbody");
        assert_eq!(tabs.docs[0].text, "body");
        tabs.revert(id, "# not a search file\n");
        assert!(tabs.docs[0].search_config().is_none());
        assert_eq!(tabs.docs[0].text, "# not a search file\n");
    }

    #[test]
    fn rerunning_an_untitled_search_is_clean_but_manual_edits_are_protected() {
        let mut tabs = Tabs::default();
        let id = tabs.new_search(query("a longer query"), "old");
        assert_eq!(tabs.docs[0].title, "Search: a longer ...");
        assert!(tabs.docs[0].path.is_none());
        tabs.docs[0].set_search_config(query("猫"));
        assert_eq!(tabs.docs[0].title, "Search: 猫");
        assert!(!tabs.docs[0].dirty());
        tabs.search_results(id, "new").unwrap();
        let doc = &mut tabs.docs[0];
        assert_eq!(doc.disk_text(), "# Query: 猫\n\nnew");
        assert!(!doc.dirty() && !doc.search_body_changed());
        let mut ed = Editor::default();
        ed.insert(doc, "note ");
        assert!(doc.dirty() && doc.search_body_changed());
        tabs.saved(id, "x.code-search".into());
        let doc = &mut tabs.docs[0];
        assert!(!doc.dirty() && doc.search_body_changed());
        doc.set_search_config(query("dog"));
        ed.undo(doc);
        assert_eq!(doc.text, "new");
        assert!(!doc.search_body_changed() && doc.dirty());
        ed.redo(doc);
        assert!(doc.search_body_changed() && doc.dirty());
        tabs.search_results(id, "note new").unwrap();
        assert!(!tabs.docs[0].search_body_changed() && tabs.docs[0].dirty());
        tabs.docs[0].set_search_config(query("猫"));
        assert!(!tabs.docs[0].dirty());
    }

    #[test]
    fn deleting_selected_file_groups_preserves_other_bytes_and_undoes_all_at_once() {
        let mut tabs = Tabs::default();
        let header = "\u{feff}# Query: 猫\r\n\r\n";
        let a = "one.txt:\r\n  3: 猫\r\n\r\n  7  tail\r\n\r\n";
        let b = "two.txt:\n  2: unchanged\r\n\n";
        let c = "three.txt:\r  9: 猫";
        let raw = format!("{header}{a}{b}{c}");
        tabs.open("test.code-search".into(), raw.clone());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        let matches: Vec<_> = doc
            .text
            .match_indices('猫')
            .map(|(i, s)| i..i + s.len())
            .collect();
        ed.select_search_matches(doc, &matches).unwrap();
        assert_eq!(ed.selection_count(), 2);
        assert!(
            ed.select_search_matches(doc, &[matches[0].start + 1..matches[0].end])
                .is_err()
        );
        assert!(
            ed.select_search_matches(doc, &vec![0..1; MAX_MATCHES + 1])
                .is_err()
        );
        assert_eq!(ed.selection_count(), 2);
        ed.delete_search_blocks(doc).unwrap();
        assert_eq!(doc.disk_text(), format!("{header}{b}"));
        assert!(doc.dirty() && doc.search_body_changed());
        ed.undo(doc);
        assert_eq!(doc.disk_text(), raw);
        assert!(!doc.dirty() && !doc.search_body_changed());
        assert_eq!(ed.selection_count(), 2);
        ed.redo(doc);
        assert_eq!(doc.disk_text(), format!("{header}{b}"));
    }
}
