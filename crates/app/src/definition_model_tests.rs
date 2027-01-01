use super::*;

fn file() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("定义 file.rs")
}

fn span(line: usize, column: usize, last: usize, end: usize) -> Value {
    json!({
        "start":{"line":line, "character":column},
        "end":{"line":last, "character":end}
    })
}

fn link(origin: Value) -> Value {
    json!({
        "originSelectionRange":origin,
        "targetUri":Url::from_file_path(file()).unwrap().to_string(),
        "targetRange":span(1,4,3,5),
        "targetSelectionRange":span(1,7,1,10)
    })
}

fn source(start: (usize, usize), end: (usize, usize)) -> Source {
    Source {
        path: file(),
        range: LspRange { start, end },
    }
}

#[test]
fn pointer_requires_a_word_cell_and_keyboard_can_land_at_its_end() {
    let text = "mod_name::r#type(cafe\u{301}_2, 字段) 🐱\nend";
    for name in ["mod_name", "type", "cafe\u{301}_2", "字段", "end"] {
        let start = text.find(name).unwrap();
        let end = start + name.len();
        assert_eq!(word(text, start, false), Some(start..end));
        assert_eq!(word(text, end, false), None);
        assert_eq!(word(text, end, true), Some(start..end));
    }
    for nonword in ['#', '(', ')', ',', ':', ' ', '🐱', '\n'] {
        assert!(word(text, text.find(nonword).unwrap(), false).is_none());
    }
    let start = text.find("字段").unwrap();
    assert_eq!(word(text, start + 3, false), Some(start..start + 6));
    assert!(word(text, start + 1, false).is_none());
    assert!(word(text, text.find('\u{301}').unwrap(), false).is_none());
    assert_eq!(word("", 0, true), None);
    assert_eq!(word(text, usize::MAX, true), None);
    assert_eq!(word(&"z".repeat(4096), 1000, false), None);
}

#[test]
fn a_single_definition_uses_origin_and_the_entire_target_body() {
    let text = "\u{feff}前\r\n🐱 obj.run()";
    let at = text.find("run").unwrap();
    let item = link(span(1, 3, 1, 10));
    let found = resolve(&item, text, word(text, at, false).unwrap()).unwrap();
    assert_eq!(found.count, 1);
    assert_eq!(&text[found.span], "obj.run");
    let target = found.target.unwrap();
    assert_eq!(target.path, file());
    let source = "\u{feff}header\r\n    fn run() {\r\n        call();\r    } // comment\n";
    assert_eq!(
        preview(source, &target).unwrap(),
        "fn run() {\n    call();\n}"
    );
    let row = json!({"uri":item["targetUri"], "range":item["targetSelectionRange"]});
    let found = resolve(&json!([row]), text, at..at + 3).unwrap();
    assert_eq!(&text[found.span], "run");
    assert_eq!(preview(source, &found.target.unwrap()).unwrap(), "run");
}

#[test]
fn count_valid_links_and_merge_only_valid_same_line_origins() {
    let text = "top\r🐱 obj.run()\nend";
    let start = text.find("run").unwrap();
    let right = link(span(1, 7, 1, 12));
    let rows = json!([
        null,
        {"uri":"file://server/secret.rs","range":span(0,0,0,1)},
        link(span(1, 3, 1, 10)),
        right, right,
        link(span(0, 0, 0, 3)),
        link(span(1, 0, 2, 2)),
        link(span(1, 1, 1, 6)),
        link(span(1, 0, 1, 20000)),
    ]);
    let found = resolve(&rows, text, start..start + 3).unwrap();
    assert_eq!(found.count, 7);
    assert_eq!(&text[found.span], "obj.run()");
    assert!(found.target.is_none());
    let rows = json!([link(Value::Null), link(span(1, 3, 1, 6))]);
    let found = resolve(&rows, text, start..start + 3).unwrap();
    assert_eq!(&text[found.span], "obj.run");
}

#[test]
fn broken_origins_fall_back_to_whole_graphemes() {
    let text = "🐱e\u{301} run";
    let start = text.find("run").unwrap();
    for invalid in [
        span(0, 1, 0, 2), // surrogate pair
        span(0, 3, 0, 4), // combining character
        span(0, 5, 0, 5),
        span(0, 8, 0, 5),
        span(0, 5, 0, 9),
        span(0, 5, 1, 0),
        json!({"start":false}),
    ] {
        let result = resolve(&link(invalid), text, start..start + 3).unwrap();
        assert_eq!(result.span, start..start + 3);
    }
    let valid = link(Value::Null);
    for invalid in [0..0, 1..4, 4..5, 5..7, 0..usize::MAX] {
        assert!(resolve(&valid, text, invalid).is_none());
    }
    assert!(resolve(&valid, "a\nb", 0..3).is_none());
}

#[test]
fn reject_invalid_targets_without_losing_the_first_local_link() {
    let valid = link(span(0, 0, 0, 2));
    let uri = &valid["targetUri"];
    let mut rows = vec![
        json!({"uri":uri,"range":span(1,4,1,3)}),
        json!({"targetUri":uri,"targetRange":span(0,2,0,4),"targetSelectionRange":span(0,0,0,4)}),
        json!({"uri":uri,"range":span(0,1,0,i32::MAX as usize + 1)}),
    ];
    for path in [
        "file:////server/share/x",
        "file://host/share/x",
        "file:///C:/f%00",
        "file:///C:/a%5cx",
        "https://example.org/x",
        "command:open",
    ] {
        rows.push(json!({"uri":path,"range":span(0,0,0,1)}));
    }
    for empty in [Value::Null, json!([]), Value::Array(rows.clone())] {
        assert!(resolve(&empty, "abc", 0..3).is_none());
    }
    rows.push(valid);
    let found = resolve(&Value::Array(rows), "abc", 0..3).unwrap();
    assert_eq!(found.count, 1);
    assert_eq!(found.span, 0..2);
    assert_eq!(found.target.unwrap().path, file());
}

#[test]
fn long_preview_stops_at_the_matching_indent_or_the_eighth_following_line() {
    let long = source((0, 2), (10, 0));
    let text = "  fn f() {\n    if set {\n      go();\n    }\n  }\n  after();\n";
    assert_eq!(
        preview(text, &long).unwrap(),
        "fn f() {\n  if set {\n    go();\n  }\n}"
    );
    let text = format!("  fn f() {{\n{}  }}", "    go();\n".repeat(18));
    let value = preview(&text, &long).unwrap();
    assert_eq!(value.matches("go();").count(), 8);
    assert!(!value.contains('}'));
    // A short explicit range is not shortened at equal indentation.
    assert_eq!(
        preview("  a\n  b\n  c", &source((0, 0), (2, 3))).unwrap(),
        "a\nb\nc"
    );
    // A blank interior line suppresses removal of a shared prefix.
    assert_eq!(
        preview("  a\n\n    b", &source((0, 0), (2, 5))).unwrap(),
        "a\n\n    b"
    );
}

#[test]
fn preview_distinguishes_missing_files_empty_text_and_surrogate_boundaries() {
    let text = "🐱 αβ\n";
    assert_eq!(
        preview(text, &source((0, 3), (0, 5))).as_deref(),
        Some("αβ")
    );
    assert!(preview(text, &source((0, 1), (0, 5))).is_none());
    assert!(preview(text, &source((0, 0), (0, 1))).is_none());
    assert!(preview(text, &source((2, 0), (3, 0))).is_none());
    assert_eq!(preview(text, &source((1, 0), (1, 0))).unwrap(), "");
    assert_eq!(preview(text, &source((0, 3), (0, 3))).unwrap(), "");
    assert_eq!(preview(text, &source((0, 3), (0, 500))).unwrap(), "αβ");
    assert_eq!(preview(text, &source((0, 3), (4, 10))).unwrap(), "αβ");
    let long = "界".repeat(100_000);
    let value = preview(&long, &source((0, 0), (0, 100_000))).unwrap();
    assert!(value.len() <= MAX_PREVIEW_BYTES && long.starts_with(&value));
}
