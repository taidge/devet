use super::*;
use std::time::{Duration, Instant};

fn files(dir: &tempfile::TempDir) -> (PathBuf, PathBuf, PathBuf) {
    let root = dunce::canonicalize(dir.path()).unwrap();
    let first = root.join("first.txt");
    let second = root.join("second.txt");
    fs::write(&first, "汉字\nnew\n").unwrap();
    fs::write(&second, "\u{feff}汉字\r\nold\r\n").unwrap();
    (root, first, second)
}

// Hold the worker reply so a disk write, editor change or newer request can
// be inserted deterministically between diff computation and presentation.
fn completed(app: &App) -> Completed {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if let Message::FileComparison(done) = app.rx.recv_timeout(remaining).unwrap() {
            return *done;
        }
    }
}

#[test]
fn explorer_compare_uses_click_order_without_opening_either_file() {
    let dir = tempfile::tempdir().unwrap();
    let (root, first, second) = files(&dir);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.cmd("collapse").unwrap();
    for path in [&second, &first] {
        app.act(Action::File(FileAction::Click(path.clone(), true, false)))
            .unwrap();
    }
    app.act(Action::File(FileAction::Menu(first))).unwrap();
    let compare = app.ui.choices.get_untracked().into_iter().find(|item| {
        matches!(&item.action, Action::File(FileAction::Batch(cmd, _)) if cmd == "compareSelected")
    }).unwrap();
    app.act(compare.action).unwrap();
    let start = Instant::now();
    while !app.diff_open() {
        app.poll();
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "{}",
            app.ui.status.get_untracked()
        );
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(app.ui.scm.title.get_untracked(), "second.txt → first.txt");
    let lines = app.ui.scm.lines.get_untracked();
    assert_eq!(lines.iter().filter(|l| l.style == "added").count(), 1);
    assert!(lines.iter().any(|l| l.text.ends_with("-old")));
    assert!(lines.iter().any(|l| l.text.ends_with("+new")));
    assert!(app.tabs.docs.is_empty());
}

#[test]
fn selected_source_is_a_path_and_both_buffers_are_read_at_compare_time() {
    let dir = tempfile::tempdir().unwrap();
    let (root, first, second) = files(&dir);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.compare_files("selectForCompare", vec![first.clone()])
        .unwrap();
    for (path, prefix) in [(&first, "left "), (&second, "right ")] {
        app.open(path.clone(), Some((2, 1))).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, prefix);
        app.edited();
    }
    let active = app.tabs.active;
    app.compare_files("compareFiles", vec![second.clone()])
        .unwrap();
    let reply = completed(&app);
    app.file_comparison_done(reply);
    let lines = app.ui.scm.lines.get_untracked();
    assert!(lines.iter().any(|l| l.text.ends_with("-left new")));
    assert!(lines.iter().any(|l| l.text.ends_with("+right old")));
    assert_eq!(app.compare_source.as_ref(), Some(&first));
    assert_eq!(app.tabs.active, active);
    assert!(app.tabs.docs.iter().all(|doc| doc.dirty()));
    assert_eq!(fs::read_to_string(first).unwrap(), "汉字\nnew\n");
    assert_eq!(
        fs::read_to_string(second).unwrap(),
        "\u{feff}汉字\r\nold\r\n"
    );
}

#[test]
fn stale_disk_or_buffer_replies_cannot_replace_the_current_view() {
    let dir = tempfile::tempdir().unwrap();
    let (root, first, second) = files(&dir);
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let paths = vec![first.clone(), second.clone()];
    app.compare_files("compareSelected", paths.clone()).unwrap();
    let reply = completed(&app);
    fs::write(&second, "longer contents after comparison").unwrap();
    app.file_comparison_done(reply);
    assert!(!app.diff_open());
    assert_eq!(app.ui.status.get_untracked(), CHANGED);

    app.open(first.clone(), None).unwrap();
    app.compare_files("compareSelected", paths.clone()).unwrap();
    let reply = completed(&app);
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "local edit");
    assert_eq!(reply.id, app.comparison);
    app.file_comparison_done(reply);
    assert!(!app.diff_open());
    assert_eq!(app.ui.status.get_untracked(), CHANGED);

    app.compare_files("compareSelected", paths).unwrap();
    let old = completed(&app);
    app.compare_files("compareSelected", vec![second, first])
        .unwrap();
    let latest = completed(&app);
    app.file_comparison_done(latest);
    app.file_comparison_done(old);
    assert_eq!(app.ui.scm.title.get_untracked(), "second.txt → first.txt");
    assert!(
        app.ui
            .scm
            .lines
            .get_untracked()
            .iter()
            .any(|l| l.text.contains("+local edit"))
    );
}

#[test]
fn invalid_selection_and_removed_source_do_not_open_a_comparison() {
    let dir = tempfile::tempdir().unwrap();
    let (root, first, second) = files(&dir);
    let outside = tempfile::NamedTempFile::new().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    assert!(
        app.compare_files("compareFiles", vec![second.clone()])
            .is_err()
    );
    assert!(
        app.compare_files("compareSelected", vec![first.clone()])
            .is_err()
    );
    for bad in [first.clone(), root.clone(), outside.path().to_owned()] {
        assert!(
            app.compare_files("compareSelected", vec![first.clone(), bad])
                .is_err()
        );
    }
    app.compare_files("selectForCompare", vec![first.clone()])
        .unwrap();
    fs::remove_file(&first).unwrap();
    assert!(
        app.compare_files("compareFiles", vec![second.clone()])
            .is_err()
    );
    fs::write(&first, b"not\0text").unwrap();
    app.compare_files("compareFiles", vec![second]).unwrap();
    let reply = completed(&app);
    app.file_comparison_done(reply);
    assert!(app.ui.status.get_untracked().contains("binary"));
    assert!(!app.diff_open());
}

#[cfg(unix)]
#[test]
fn replacing_a_source_directory_with_a_link_cannot_escape_the_workspace() {
    let dir = tempfile::tempdir().unwrap();
    let (root, first, _) = files(&dir);
    let outside = tempfile::tempdir().unwrap();
    let folder = root.join("local");
    fs::create_dir(&folder).unwrap();
    let path = folder.join("source");
    fs::write(&path, "inside").unwrap();
    fs::write(outside.path().join("source"), "outside").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.compare_files("selectForCompare", vec![path]).unwrap();
    fs::rename(&folder, root.join("moved")).unwrap();
    std::os::unix::fs::symlink(outside.path(), folder).unwrap();
    assert!(app.compare_files("compareFiles", vec![first]).is_err());
    assert!(!app.diff_open());
}
