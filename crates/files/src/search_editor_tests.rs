use super::*;
use crate::{ScopeFilter, preview_scoped, search_scoped};

fn query(value: &str) -> Config {
    Config {
        query: value.into(),
        ..Config::default()
    }
}

fn run(root: &Path, config: &Config, open: &HashMap<PathBuf, String>) -> Results {
    let result = search(root, config, open, &AtomicBool::new(false)).unwrap();
    assert!(result.text.len() + config.header().len() <= MAX_BYTES as usize);
    assert_eq!(highlights(config, &result.text).unwrap(), result.matches);
    result
}

fn slices(result: &Results) -> Vec<&str> {
    result
        .matches
        .iter()
        .map(|r| &result.text[r.clone()])
        .collect()
}

#[test]
fn counts_and_padded_rows_serialize_once_per_line_in_workspace_order() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("b")).unwrap();
    fs::write(
        root.join("a.txt"),
        format!("foo bar foo{}x foo", "\n".repeat(9)),
    )
    .unwrap();
    fs::write(root.join("b/c.txt"), "\n\nfoo").unwrap();
    let result = run(root, &query("foo"), &HashMap::new());
    assert_eq!(
        result.text,
        "4 results - 2 files\n\na.txt:\n   1: foo bar foo\n  10: x foo\n\nb/c.txt:\n  3: foo\n"
    );
    assert_eq!(slices(&result), ["foo"; 4]);
    assert!(!result.limited);
    let second = location(root, &result.text, result.matches[1].start).unwrap();
    assert_eq!((second.line, second.column), (1, 9));
    assert_eq!(second.expected.as_deref(), Some("foo bar foo"));
    let title = location(root, &result.text, result.text.find("b/c").unwrap()).unwrap();
    assert_eq!(
        title.path,
        dunce::canonicalize(root.join("b/c.txt")).unwrap()
    );
    assert_eq!((title.line, title.column, title.expected), (1, 1, None));
    assert!(location(root, &result.text, 0).is_err());
    assert_eq!(
        run(root, &query("missing"), &HashMap::new()).text,
        "No Results\n"
    );
}

#[test]
fn context_merges_nearby_windows_and_leaves_a_gap_between_distant_groups() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("example"),
        "one\nhit\n  three\nfour\nfive\nsix\nseven\neight\nnine\nhit\nhit\ntwelve",
    )
    .unwrap();
    let config = Config {
        context: 1,
        ..query("hit")
    };
    let result = run(root, &config, &HashMap::new());
    assert_eq!(
        result.text,
        concat!(
            "3 results - 1 file\n\nexample:\n",
            "   1  one\n   2: hit\n   3    three\n\n",
            "   9  nine\n  10: hit\n  11: hit\n  12  twelve\n",
        )
    );
    let at = result.text.find("three").unwrap();
    let found = location(root, &result.text, at).unwrap();
    assert_eq!((found.line, found.column), (3, 3));
    assert_eq!(found.expected.as_deref(), Some("  three"));
    assert_eq!(
        location(root, &result.text, result.text.find("  12").unwrap())
            .unwrap()
            .line,
        12
    );
}

#[test]
fn multiline_ranges_and_source_positions_survive_utf16_bom_and_crlf() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("中 文.rs"), "\u{feff}🦀b\r\ncd\ref").unwrap();
    let config = query("b\r\ncd\ne");
    let result = run(root, &config, &HashMap::new());
    assert_eq!(
        result.text,
        "1 result - 1 file\n\n中 文.rs:\n  1: 🦀b\n  2: cd\n  3: ef\n"
    );
    assert_eq!(slices(&result), ["b\n", "cd\n", "e"]);
    let found = location(root, &result.text, result.matches[0].start).unwrap();
    assert_eq!((found.line, found.column), (1, 3));
    assert_eq!(found.expected.as_deref(), Some("🦀b"));
    let crlf = result.text.replace('\n', "\r\n");
    let spans = highlights(&config, &crlf).unwrap();
    assert_eq!(&crlf[spans[0].clone()], "b\r\n");
    assert_eq!(location(root, &crlf, spans[1].start).unwrap().column, 1);
    assert!(location(root, &result.text, result.text.find("🦀").unwrap() + 1).is_err());
}

#[test]
fn zero_width_and_word_matches_preserve_empty_rows_and_utf8_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("x"), "猫\n🦀\n").unwrap();
    let config = Config {
        regex: true,
        ..query("^")
    };
    let result = run(root, &config, &HashMap::new());
    assert_eq!(slices(&result), [""; 3]);
    for (i, hit) in result.matches.iter().enumerate() {
        let here = location(root, &result.text, hit.start).unwrap();
        assert_eq!((here.line, here.column), (i + 1, 1));
    }
    let line_break = run(root, &query("\n"), &HashMap::new());
    assert_eq!(slices(&line_break), ["\n", "", "\n", ""]);
    fs::write(root.join("x"), "cat Cat cat2 界cat 🐈cat").unwrap();
    let config = Config {
        case_sensitive: true,
        whole_word: true,
        ..query("cat")
    };
    assert_eq!(slices(&run(root, &config, &HashMap::new())), ["cat", "cat"]);
}

#[test]
fn restored_highlights_do_not_cross_context_missing_rows_labels_or_other_files() {
    let text = concat!(
        "x results\n\nx:\n  1  x\n  2: x\n  3: y\n  4  x\n",
        "  5: x\n  7: y\n  8: x\n\nother:\n  9: y\n  10: x\n",
    );
    let config = Config {
        context: usize::MAX,
        ..query("x\ny")
    };
    let ranges = highlights(&config, text).unwrap();
    assert_eq!(ranges.len(), 2);
    assert_eq!(&text[ranges[0].clone()], "x\n");
    assert_eq!(ranges[0].start, text.find("x\n  3").unwrap());
    assert_eq!(highlights(&query("x"), text).unwrap().len(), 4);
}

#[test]
fn open_buffers_replace_disk_and_obey_scope_and_ignore_rules() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("target")).unwrap();
    fs::write(root.join(".gitignore"), "ignored.rs\n").unwrap();
    for file in [
        "disk.rs",
        "open.rs",
        "ignored.rs",
        "target/generated.rs",
        "src/skip.rs",
        "other.md",
    ] {
        fs::write(root.join(file), "needle on disk").unwrap();
    }
    let open = HashMap::from([
        (root.join("open.rs"), "already edited".to_owned()),
        (root.join("src/unsaved.rs"), "needle live".to_owned()),
        (root.join("ignored.rs"), "needle ignore".to_owned()),
        (root.join("src/skip.rs"), "needle excluded".to_owned()),
        (
            root.join("target/generated.rs"),
            "needle artifact".to_owned(),
        ),
        (root.join("../outside.rs"), "needle outside".to_owned()),
        (root.join("bad.rs"), "needle\0binary".to_owned()),
    ]);
    let mut config = Config {
        include: "*.rs".into(),
        exclude: "skip.rs".into(),
        ..query("needle")
    };
    let result = run(&root, &config, &open);
    assert_eq!(result.matches.len(), 2);
    assert!(result.text.contains("needle on disk"));
    assert!(result.text.contains("needle live"));
    config.only_open = true;
    let result = run(&root, &config, &open);
    assert_eq!(result.matches.len(), 1);
    assert_eq!(
        location(&root, &result.text, result.matches[0].start)
            .unwrap()
            .path,
        root.join("src/unsaved.rs")
    );
    config.use_ignores = false;
    assert_eq!(run(&root, &config, &open).matches.len(), 2);
    config.only_open = false;
    assert_eq!(run(&root, &config, &open).matches.len(), 3);
}

#[test]
fn serialized_search_files_never_enter_any_result_or_replacement_batch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    for name in [
        "results.code-search",
        ".code-search",
        "NEW.CODE-SEARCH",
        "actual.txt",
    ] {
        fs::write(root.join(name), "needle").unwrap();
    }
    let open = HashMap::from([(root.join("results.code-search"), "needle".to_owned())]);
    let scope = ScopeFilter::default();
    let opts = Options::default();
    let result = run(&root, &query("needle"), &open);
    assert_eq!(result.matches.len(), 1);
    let only = Config {
        only_open: true,
        ..query("needle")
    };
    assert!(run(&root, &only, &open).matches.is_empty());
    let hits = search_scoped(&root, "needle", opts, 10, &scope, &open).unwrap();
    let replacements = preview_scoped(&root, "needle", opts, "new", &scope, &open).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(replacements.len(), 1);
    assert_eq!(replacements[0].path, root.join("actual.txt"));
    assert_eq!(hits[0].path, replacements[0].path);
}

#[test]
fn capacity_is_enforced_on_matches_multiline_pieces_and_complete_body_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("data");
    fs::write(&file, "a".repeat(MAX_HITS + 1)).unwrap();
    let result = run(dir.path(), &query("a"), &HashMap::new());
    assert!(result.limited);
    assert!(result.text.contains(WARNING));
    assert_eq!(result.matches.len(), MAX_HITS);
    fs::write(&file, format!("a{}z", "\n".repeat(MAX_PIECES))).unwrap();
    let config = Config {
        regex: true,
        ..query("(?s)a.*z")
    };
    let result = run(dir.path(), &config, &HashMap::new());
    assert!(result.limited);
    assert!(result.matches.is_empty());
    fs::write(&file, format!("a{}", "b".repeat(MAX_BYTES as usize - 1))).unwrap();
    let result = run(dir.path(), &query("a"), &HashMap::new());
    assert!(result.limited);
    assert_eq!(result.text, format!("No Results\n{WARNING}\n"));
}

#[test]
fn cancellation_invalid_options_and_unsafe_body_locations_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let open = HashMap::new();
    assert!(search(root, &query("a"), &open, &AtomicBool::new(true)).is_err());
    for config in [
        Config {
            regex: true,
            ..query("[")
        },
        Config {
            include: "[".into(),
            ..query("a")
        },
        Config {
            context: MAX_CONTEXT + 1,
            ..query("a")
        },
    ] {
        assert!(search(root, &config, &open, &AtomicBool::new(false)).is_err());
    }
    for label in [
        "/etc/passwd",
        "C:\\work\\file",
        "file:stream",
        "../other",
        "sub/../other",
        "dir\\..\\outside",
        "./alias",
        "\\\\server\\share",
        ".git/config",
        "test.code-search",
    ] {
        let body = format!("{label}:\n  1: line");
        assert!(location(root, &body, body.len()).is_err(), "{label}");
    }
    for body in [
        "  1: orphan",
        "file:\n  0: invalid",
        "file:\ncomment\n  2: stale",
    ] {
        assert!(location(root, body, body.len()).is_err());
    }
}

#[cfg(unix)]
#[test]
fn linked_directories_and_replaced_files_do_not_redirect_open_results() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let other = tempfile::tempdir().unwrap();
    let external = other.path().join("secret");
    fs::write(&external, "needle").unwrap();
    std::os::unix::fs::symlink(other.path(), root.join("link")).unwrap();
    std::os::unix::fs::symlink(external, root.join("alias")).unwrap();
    let open = HashMap::from([(root.join("link/secret"), "needle".to_string())]);
    let config = Config {
        only_open: true,
        ..query("needle")
    };
    assert!(run(&root, &config, &open).matches.is_empty());
    assert!(run(&root, &query("needle"), &open).matches.is_empty());
    for label in ["link/secret", "alias"] {
        let body = format!("{label}:\n  1: needle");
        assert!(location(&root, &body, body.len()).is_err());
    }
}
