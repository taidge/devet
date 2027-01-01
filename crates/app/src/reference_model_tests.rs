use super::*;

fn path(name: &str) -> PathBuf {
    let root = if cfg!(windows) { "D:/work" } else { "/work" };
    Path::new(root).join(name)
}

fn span(a: usize, b: usize, c: usize, d: usize) -> Value {
    json!({
        "start":{"line":a,"character":b},
        "end":{"line":c,"character":d}
    })
}

fn at(name: &str, line: usize, column: usize) -> Location {
    Location {
        path: path(name),
        line,
        column,
    }
}

fn item(name: &str, line: usize, column: usize) -> Value {
    json!({"uri":uri(&path(name)), "range":span(line, column, line, column + 1)})
}

fn target(start: (usize, usize), end: (usize, usize)) -> Target {
    Target {
        at: at("example.rs", start.0, start.1),
        end,
        group: 0,
    }
}

#[test]
fn sorts_and_deduplicates_by_effective_range_and_remembers_first_valid_item() {
    let link = json!({
        "targetUri":uri(&path("b 文件.rs")),
        "targetRange":span(0,0,5,6),
        "targetSelectionRange":span(3,1,3,2)
    });
    let only = parse(&link).unwrap();
    assert_eq!(only.items[0].at, at("b 文件.rs", 4, 2));
    assert_eq!(only.items[0].end, (4, 3));
    assert_eq!(only.cycle(0, false), 0);
    assert_eq!(only.cycle(0, true), 0);
    let response = json!([
        null, link, item("a.rs", 2, 3), item("b 文件.rs", 1, 0),
        item("b 文件.rs", 3, 1), item("a.rs", 2, 3),
        {"targetUri":uri(&path("a.rs")), "targetRange":span(2,3,2,3)}
    ]);
    let model = parse(&response).unwrap();
    assert_eq!(model.groups.len(), 2);
    assert_eq!(model.groups[0].path, path("a.rs"));
    assert_eq!(model.groups[0].items, 0..2);
    assert_eq!(model.groups[1].items, 2..4);
    assert_eq!(model.items[0].group, 0);
    assert_eq!(model.items[0].end, (3, 4));
    assert_eq!(model.items[1].end, (3, 5));
    assert_eq!(model.items[2].at, at("b 文件.rs", 2, 1));
    assert_eq!(model.items[3].group, 1);
    assert_eq!(model.first, 3);
    assert_eq!(
        model.items[model.first],
        Target {
            group: 1,
            ..only.items[0].clone()
        }
    );
    assert_eq!(model.cycle(1, false), 2);
    assert_eq!(model.cycle(2, true), 1);
    assert_eq!(model.cycle(3, false), 0);
    assert_eq!(model.cycle(0, true), 3);
    assert_eq!(model.cycle(usize::MAX, true), model.first);
    assert!(!model.truncated);
}

#[test]
fn nearest_prioritizes_common_uri_then_weighted_distance_and_source_order() {
    let model = parse(&json!([
        item("src/z.rs", 10, 0),
        item("out/other", 5, 0),
        item("src/z.rs", 9, 130),
        item("out/other2", 400, 0),
        item("src/z.rs", 9, 132)
    ]))
    .unwrap();
    let nearest = |p: Location| model.items[model.nearest(&p)].at.clone();
    assert_eq!(nearest(at("src/new.rs", 6, 1)), at("src/z.rs", 11, 1));
    assert_eq!(nearest(at("src/z.rs", 10, 1)), at("src/z.rs", 11, 1));
    assert_eq!(nearest(at("src/z.rs", 10, 132)), at("src/z.rs", 10, 131));
    assert_eq!(nearest(at("out/other222", 6, 1)), at("out/other2", 401, 1));
    assert_eq!(nearest(at("out/other.rs", 6, 1)), at("out/other", 6, 1));
}

#[test]
fn only_local_paths_and_valid_nonreversed_positions_can_be_previewed() {
    for value in [Value::Null, json!([]), json!({}), json!([false, "no"])] {
        assert!(parse(&value).is_err());
    }
    let mut rows = vec![];
    for url in [
        "https://example.org/src.rs",
        "file://fileserver/share/src.rs",
        "file:////fileserver/share/src.rs",
        "file:relative.rs",
        "file:///C:/bad%00.rs",
        "file:///C:/test.rs?query",
        "file:///C:/directory%2f..%2fsecret.rs",
        "file:///C:/directory%5cname.rs",
        "file:///C:/bad%XZ.rs",
    ] {
        rows.push(json!({"uri":url,"range":span(0,0,1,0)}));
        rows.push(json!({"targetUri":url,"targetRange":span(0,0,1,0)}));
    }
    let uri = uri(&path("valid.rs"));
    for bad in [
        span(1, 1, 0, 5),
        span(1, 9, 1, 1),
        span(0, 0, 1, i32::MAX as usize + 1),
        json!({"start":{"line":0,"character":1},"end":{"line":0}}),
        json!({"start":{"line":0,"character":-1},"end":{"line":0,"character":1}}),
    ] {
        rows.push(json!({"uri":uri,"range":bad}));
        rows.push(json!({"targetUri":uri,"targetRange":span(0,0,2,0),"targetSelectionRange":bad}));
    }
    rows.push(
        json!({"targetUri":uri, "targetRange":span(0,1,2,0), "targetSelectionRange":span(0,0,0,2)}),
    );
    assert!(parse(&Value::Array(rows.clone())).is_err());
    rows.push(item("valid.rs", 0, 0));
    let model = parse(&Value::Array(rows)).unwrap();
    assert_eq!(model.items.len(), 1);
    assert_eq!(model.items[0].at, at("valid.rs", 1, 1));
}

#[cfg(windows)]
#[test]
fn drive_aliases_group_and_device_stream_paths_are_rejected() {
    let model = parse(&json!([
        {"uri":"file:///d%3A/work/a.rs","range":span(0,0,1,2)},
        {"uri":"file:///D:/work/a.rs","range":span(0,0,1,2)},
        {"uri":"file:///D:/work/com1.log","range":span(0,0,1,2)},
        {"uri":"file:///D:/work/a.rs:stream","range":span(0,0,1,2)}
    ]))
    .unwrap();
    assert_eq!(model.groups.len(), 1);
    assert_eq!(model.items.len(), 1);
    assert_eq!(model.items[0].at.path, path("a.rs"));
}

#[test]
fn limit_counts_distinct_targets_and_keeps_the_provider_order_cutoff() {
    let mut rows: Vec<_> = (0..MAX_ITEMS).rev().map(|i| item("a.rs", i, 0)).collect();
    rows.push(item("a.rs", 1, 0));
    let mut response = Value::Array(rows);
    let model = parse(&response).unwrap();
    assert_eq!(model.items.len(), MAX_ITEMS);
    assert_eq!(model.first, MAX_ITEMS - 1);
    assert!(!model.truncated);
    response.as_array_mut().unwrap().push(item("z.rs", 7, 0));
    let model = parse(&response).unwrap();
    assert_eq!(model.items.len(), MAX_ITEMS);
    assert_eq!(model.groups.len(), 1);
    assert_eq!(model.groups[0].items, 0..MAX_ITEMS);
    assert!(model.truncated);
}

#[test]
fn validate_utf16_multiline_and_normalized_newlines() {
    let text = "\u{feff}first\r\n🐱\t界!\rall\nlast😀.\n";
    for (a, b) in [
        ((1, 1), (1, 6)),
        ((2, 4), (4, 7)),
        ((2, 1), (3, 1)),
        ((2, 3), (2, 3)),
        ((5, 1), (5, 1)),
    ] {
        validate(text, &target(a, b)).unwrap();
    }
    assert!(validate(text, &target((1, 1), (1, 7))).is_err());
    validate("", &target((1, 1), (1, 1))).unwrap();
}

#[test]
fn both_endpoints_must_be_valid_even_outside_the_viewport() {
    let text = "🐱\r\nb";
    for (start, end) in [
        ((0, 1), (1, 1)),
        ((1, 0), (1, 1)),
        ((1, 2), (1, 3)),
        ((1, 1), (1, 2)),
        ((1, 3), (1, 1)),
        ((1, 4), (2, 1)),
        ((1, 1), (2, 3)),
        ((1, 1), (3, 1)),
        ((1, 1), (2, 0)),
        ((usize::MAX, 1), (usize::MAX, 1)),
    ] {
        assert!(validate(text, &target(start, end)).is_err());
    }
    let text = format!("{}😀", "line\n".repeat(50));
    assert!(validate(&text, &target((6, 1), (51, 2))).is_err());
    validate(&text, &target((6, 1), (51, 3))).unwrap();
}

#[test]
fn long_line_validation_respects_utf16_columns() {
    let text = format!("{}name{}", "鱼".repeat(10000), "\t".repeat(10000));
    validate(&text, &target((1, 10001), (1, 20005))).unwrap();
    assert!(validate(&text, &target((1, 10001), (1, 20006))).is_err());
}
