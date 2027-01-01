use super::*;
use std::fs;

fn fixture(check: impl FnOnce(&mut App, &Path)) {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, &root);
    check(&mut app, &root);
}

fn edit(path: &Path, disk: &str, old: &str, new: &str) -> BufferEdit {
    BufferEdit {
        before: Some(path.to_owned()),
        after: path.to_owned(),
        disk: disk.into(),
        old: old.into(),
        new: new.into(),
    }
}

fn document<'a>(app: &'a App, path: &Path) -> &'a Document {
    let id = app.tabs.find_path(path).unwrap();
    app.tabs.docs.iter().find(|doc| doc.id == id).unwrap()
}

#[test]
fn buffers_follow_the_move_and_restore_a_new_tab_before_removal() {
    fixture(|app, root| {
        let active = app.tabs.new_file();
        let original = root.join("original.txt");
        let renamed = root.join("改名.txt");
        let created = root.join("new.txt");
        let disk = "\u{feff}🦀old\r\none\nlast\r";
        fs::write(&original, disk).unwrap();
        let mut moved = edit(&original, disk, "🦀old\none\nlast\n", "🦀new\none\nlast\n");
        moved.after = renamed.clone();
        let mut fresh = edit(&created, "", "", "new content\n");
        fresh.before = None;
        let group = BufferGroup(vec![moved, fresh]);
        assert!(group.allows_removal(&created));
        for path in [root, &original, &renamed, &created.join("child")] {
            assert!(!group.allows_removal(path));
        }
        group.validate(app, false).unwrap();
        fs::rename(&original, &renamed).unwrap();
        fs::write(&created, "").unwrap();
        group.apply(app, false);
        assert_eq!(app.tabs.active, Some(active));
        assert_eq!(
            document(app, &renamed).disk_text(),
            "\u{feff}🦀new\r\none\nlast\r"
        );
        assert_eq!(document(app, &renamed).original(), disk);
        assert_eq!(document(app, &created).text, "new content\n");
        assert!(document(app, &created).dirty());
        assert_eq!(fs::read_to_string(&created).unwrap(), "");
        group.validate(app, true).unwrap();
        // Undo is invoked after the journal, but before tab paths change.
        fs::remove_file(&created).unwrap();
        fs::rename(&renamed, &original).unwrap();
        group.apply(app, true);
        assert_eq!(document(app, &renamed).disk_text(), disk);
        assert!(!document(app, &renamed).dirty());
        assert!(!document(app, &created).dirty());
        assert_eq!(app.tabs.active, Some(active));
    });
}

#[test]
fn local_and_file_history_share_one_change_even_on_dirty_mixed_endings() {
    fixture(|app, root| {
        let path = root.join("mixed.txt");
        let disk = "\u{feff}a\r\n🦀b\nc\r";
        fs::write(&path, disk).unwrap();
        app.tabs.open(path.clone(), disk.into());
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "//");
        ed.set_head(8, false);
        ed.set_head(4, true);
        doc.track_columns(true);
        let old = doc.text.clone();
        let raw = doc.disk_text();
        let group = BufferGroup(vec![edit(&path, disk, &old, "//a\nc\n")]);
        group.validate(app, false).unwrap();
        group.apply(app, false);
        let (doc, ed) = app.active().unwrap();
        assert_eq!(doc.disk_text(), "\u{feff}//a\r\nc\r");
        assert_eq!(doc.take_line_edits(), [(2, 1, 0)]);
        assert_eq!(doc.take_anchor_edits().len(), 1);
        assert_eq!(ed.head, 4);
        group.validate(app, true).unwrap();
        group.apply(app, true);
        let (doc, ed) = app.active().unwrap();
        assert_eq!(doc.disk_text(), raw);
        assert_eq!((ed.head, ed.anchor), (4, 8));
        assert_eq!(doc.take_line_edits(), [(2, 0, 1)]);
        ed.undo(doc);
        assert_eq!(doc.disk_text(), disk);
        ed.redo(doc);
        assert_eq!(doc.disk_text(), raw);
        group.validate(app, false).unwrap();
        group.apply(app, false);
        let (doc, ed) = app.active().unwrap();
        assert_eq!(doc.text, "//a\nc\n");
        ed.undo(doc);
        assert_eq!(doc.disk_text(), raw);
        ed.redo(doc);
        assert_eq!(doc.text, "//a\nc\n");
    });
}

#[test]
fn replacing_an_occurrence_does_not_expand_snippets_or_linked_edits() {
    fixture(|app, root| {
        let path = root.join("linked.txt");
        fs::write(&path, "").unwrap();
        app.tabs.open(path.clone(), String::new());
        let group = BufferGroup(vec![edit(&path, "", "old old", "longer old")]);
        for snippet in [true, false] {
            let (doc, ed) = app.active().unwrap();
            if snippet {
                ed.insert_snippet(doc, "${1:old} $1").unwrap();
                assert!(ed.snippet_active(doc));
            } else {
                ed.set_head(1, false);
                ed.begin_linked(doc, vec![0..3, 4..7], None).unwrap();
            }
            group.validate(app, false).unwrap();
            group.apply(app, false);
            let (doc, ed) = app.active().unwrap();
            assert_eq!(doc.text, "longer old");
            assert!(!ed.snippet_active(doc));
            assert!(ed.linked_ranges(doc).is_empty());
            group.validate(app, true).unwrap();
            group.apply(app, true);
            assert_eq!(document(app, &path).text, "old old");
        }
    });
}

#[test]
fn changed_disk_editor_destination_and_missing_dirty_participant_abort_before_apply() {
    fixture(|app, root| {
        let path = root.join("original.txt");
        let dest = root.join("moved.txt");
        fs::write(&path, "a\r\n").unwrap();
        let mut moved = edit(&path, "a\r\n", "a\n", "new\n");
        moved.after = dest.clone();
        let group = BufferGroup(vec![moved]);
        fs::write(&dest, "occupied").unwrap();
        assert!(group.validate(app, false).is_err());
        fs::remove_file(&dest).unwrap();
        let id = app.tabs.open(dest.clone(), "stale".into());
        assert!(group.validate(app, false).is_err());
        app.tabs.close(id);
        fs::write(&path, "a\n").unwrap();
        assert!(group.validate(app, false).is_err());
        fs::write(&path, "a\r\n").unwrap();
        group.validate(app, false).unwrap();
        fs::rename(&path, &dest).unwrap();
        group.apply(app, false);
        fs::write(&path, "occupied").unwrap();
        assert!(group.validate(app, true).is_err());
        fs::remove_file(&path).unwrap();
        let id = app.tabs.find_path(&dest).unwrap();
        app.tabs.select(id);
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "user change");
        assert!(group.validate(app, true).is_err());
        let (doc, ed) = app.active().unwrap();
        ed.undo(doc);
        group.validate(app, true).unwrap();
        app.tabs.close(id);
        assert!(group.validate(app, true).is_err());
    });
}

#[test]
fn invalid_or_oversize_buffers_cannot_pass_preflight() {
    fixture(|app, root| {
        BufferGroup::default().validate(app, false).unwrap();
        BufferGroup::default().validate(app, true).unwrap();
        let path = root.join("file.txt");
        fs::write(&path, "a\r\n").unwrap();
        let file = edit(&path, "a\r\n", "a\n", "b\n");
        let mut invalid = BufferGroup(vec![file.clone(), file.clone()]);
        assert!(invalid.validate(app, false).is_err());
        invalid.0[1].after = root.join("../other.txt");
        assert!(invalid.validate(app, false).is_err());
        let mut group = BufferGroup(vec![file]);
        group.0[0].new = "\n".repeat(workspace::MAX_BYTES as usize / 2 + 1);
        assert!(group.validate(app, false).is_err());
        assert!(group.retained_bytes() > group.0[0].new.len() + group.0[0].disk.len());
    });
}
