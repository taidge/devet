use super::super::tests::wait_for;
use super::*;
use std::fs;

fn project() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(temp.path()).unwrap();
    fs::write(
        root.join("home.md"),
        "./notes.md#L2,3\n[code](source.rs#L3)\nhttps://example.invalid/about\n",
    )
    .unwrap();
    fs::write(
        root.join("notes.md"),
        "# Title\nabcd\n## Next steps\n## Next steps\n",
    )
    .unwrap();
    fs::write(root.join("source.rs"), "// comment\n\nfn main() {}\n").unwrap();
    (temp, root)
}

#[test]
fn targets_resolve_local_urls_drive_paths_fragments_and_unicode() {
    let (_dir, root) = project();
    let base = root.join("home.md");
    let file = root.join("笔 记.md");
    fs::write(&file, "# 开始\n").unwrap();
    let url = Url::from_file_path(&file).unwrap();
    for raw in [
        url.as_str(),
        "file:///./笔%20记.md",
        "./笔%20记.md",
        file.to_str().unwrap(),
    ] {
        assert_eq!(
            target::resolve(Some(&base), raw),
            Ok(Destination::File(file.clone(), String::new())),
            "{raw}"
        );
    }
    assert_eq!(
        target::resolve(Some(&base), "#L1,5").unwrap(),
        Destination::File(base.clone(), "L1,5".into())
    );
    let text = fs::read_to_string(root.join("notes.md")).unwrap();
    for (s, expected) in [
        ("next-steps", (3, 1)),
        ("next-steps-1", (4, 1)),
        ("L3-L4", (3, 1)),
        ("L2C4", (2, 4)),
        ("2:3", (2, 3)),
    ] {
        assert_eq!(target::position(s, &text).unwrap(), expected)
    }
    assert!(target::position("missing", &text).is_err());
    assert_eq!(target::position("开始", "# 开始").unwrap(), (1, 1));
    for bad in [
        "command:open",
        "data:text/plain,hi",
        "javascript:foo",
        "https://name@example.invalid",
        "file://remote.invalid/share",
        "//example.invalid/foo",
        r"\\host\share",
        "./%00file",
        "./notes.md%3Adata",
        "./%2F%2Fmissing",
        "./",
        "missing.md",
    ] {
        assert!(target::resolve(Some(&base), bad).is_err(), "{bad}");
    }
}

#[test]
fn palette_keeps_link_identity_and_pointer_navigation_has_history() {
    let (_dir, root) = project();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let home = root.join("home.md");
    app.open(home.clone(), Some((1, 1))).unwrap();
    let x = viewport::x(3) + 1.;
    let y = viewport::TOP + 4.;
    app.hot_link(Some((false, x, y)));
    assert!(app.services.links.active.is_some());
    assert!(!app.link_click(viewport::x(28), y));
    assert!(app.link_click(x, y));
    assert_eq!(
        app.location().unwrap(),
        Location {
            path: root.join("notes.md"),
            line: 2,
            column: 3
        }
    );
    app.back();
    assert_eq!(app.location().unwrap().path, home);
    app.act(Action::Cmd("documentLinks".into())).unwrap();
    assert_eq!(app.ui.choices.get_untracked().len(), 3);
    app.act(Action::Filter("source".into())).unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(app.location().unwrap().line, 3);
    app.back();
    let (doc, ed) = app.active().unwrap();
    ed.insert(doc, "prefix ");
    app.edited();
    assert!(app.act(rows[0].action.clone()).is_err());
    app.cmd("toggleLinks").unwrap();
    assert!(app.cmd("openLink").is_err());
    assert!(!app.link_click(x, y));
    app.cmd("toggleLinks").unwrap();
    assert_eq!(app.link_cache().unwrap().displayed.len(), 3);
}

#[test]
fn multiple_selection_ends_deduplicate_and_review_before_any_navigation() {
    let (_dir, root) = project();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let home = root.join("home.md");
    app.open(home.clone(), Some((1, 2))).unwrap();
    let (doc, ed) = app.active().unwrap();
    ed.toggle_cursor(doc, 5);
    ed.toggle_cursor(doc, doc.text.find("source").unwrap());
    ed.toggle_cursor(doc, doc.text.find("https").unwrap());
    app.cmd("openLink").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "review");
    let preview = app.ui.review.get_untracked();
    assert_eq!(preview.matches("notes.md").count(), 1);
    assert!(preview.contains("source.rs") && preview.contains("https://example.invalid/about"));
    assert_eq!(app.location().unwrap().path, home);
    assert_eq!(app.choice, 0);
    app.finish_review(app.review_id, false).unwrap();
    assert!(app.services.history.is_empty());
    let (doc, ed) = app.active().unwrap();
    ed.toggle_cursor(doc, doc.text.find("https").unwrap());
    app.cmd("openLink").unwrap();
    assert_eq!(app.services.history.len(), 2);
    assert_eq!(app.location().unwrap().path, root.join("source.rs"));
}

#[test]
fn outside_file_review_rechecks_origin_and_accepts_only_a_current_choice() {
    let (_dir, root) = project();
    let nested = root.join("sub");
    fs::create_dir(&nested).unwrap();
    let home = nested.join("readme.md");
    fs::write(&home, "../notes.md#next-steps\n").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &nested);
    app.open(home.clone(), None).unwrap();
    app.cmd("openLink").unwrap();
    assert!(
        app.ui
            .review
            .get_untracked()
            .contains("outside the workspace")
    );
    app.active().unwrap().1.set_head(3, false);
    assert!(app.finish_review(app.review_id, true).is_err());
    assert_eq!(app.location().unwrap().path, home);
    app.cmd("openLink").unwrap();
    app.finish_review(app.review_id, true).unwrap();
    assert_eq!(
        app.location().unwrap(),
        Location {
            path: root.join("notes.md"),
            line: 3,
            column: 1
        }
    );
}

#[test]
fn background_scanner_discards_earlier_revisions_and_updates_both_views() {
    let (_dir, root) = project();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    let doc = app.tabs.open(
        root.join("large.md"),
        format!("./notes.md\n{}", "x".repeat(45000)),
    );
    app.show(None);
    let old = app.services.links.files[&doc].scan.unwrap();
    let (d, e) = app.active().unwrap();
    e.insert(d, "./source.rs\n");
    app.edited();
    app.links_scanned(old, vec![]);
    assert!(app.services.links.files[&doc].scan.is_some());
    app.cmd("split").unwrap();
    wait_for(&mut app, 10, |a| {
        a.services.links.files[&doc].scan.is_none()
    });
    assert_eq!(app.link_cache().unwrap().displayed.len(), 2);
    let x = viewport::x(2);
    let y = viewport::TOP + 5.;
    let a = app.link_hit(true, x, y).unwrap();
    let b = app.link_hit(false, x, y).unwrap();
    assert_eq!(a, b);
    app.hot_link(Some((true, x, y)));
    assert_eq!(app.services.links.active.unwrap().0, !app.panes.right);
    app.hot_link(None);
    assert!(app.services.links.active.is_none());
}

pub(in crate::app::services) fn verify_clangd(app: &mut App) {
    let path = app.root.join("record.h");
    fs::write(&path, "struct Record {};\n").unwrap();
    let (doc, ed) = app.active().unwrap();
    let id = doc.id;
    ed.select_all(doc);
    ed.insert(doc, "#include \"record.h\"\nstruct Invoice : Record {};\n");
    ed.jump(doc, 1, 13, false);
    app.edited();
    wait_for(app, 30, |a| a.services.links.files[&id].listing.is_none());
    assert!(
        app.link_cache()
            .unwrap()
            .provider
            .iter()
            .any(|l| l.span.contains(&12))
    );
    app.cmd("openLink").unwrap();
    wait_for(app, 30, |a| a.services.links.pending.is_none());
    assert_eq!(app.location().unwrap().path, path);
    app.back();
    assert_eq!(app.location().unwrap().column, 13);
    eprintln!("clangd documentLink · current unsaved include navigated and returned");
}
