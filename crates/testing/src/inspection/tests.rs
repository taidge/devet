use super::*;

fn error(text: &str) -> Inspection {
    inspect(&Message {
        text: text.into(),
        error: true,
        location: None,
    })
}

const FAILED: &str = "assertion `left == right` failed";

#[test]
fn strips_terminal_commands_even_when_incomplete_and_never_follows_hyperlinks() {
    let input = concat!(
        "\x1b[31;1m错误\x1b[0m\t\u{9b}5mλ\r\n",
        "\x1b]8;;https://example.invalid/\x1b\\source\x1b]8;;\x1b\\",
        "\x1b]52;c;payload\x07",
        "\u{9d}title\u{9c}",
        "\x1bPdata\x1b\\\x1b_hidden\x1b\\",
        "\x1b(B\u{202e}\0\x7f\x08🦀",
        "\x1b]never closed\nstack backtrace:\n0: hidden"
    );
    let view = error(input);
    assert_eq!(view.text, "错误\tλ\nsource🦀");
    assert!(view.frames.is_empty());
    for suffix in [
        "\x1b",
        "\x1b[38;2;12",
        "\x1b]8;unfinished",
        "\u{90}data",
        "\x1b(",
    ] {
        assert_eq!(error(&format!("kept{suffix}")).text, "kept");
    }
    assert_eq!(error("前\x1b[31\n后").text, "前\n后");
}

#[test]
fn equality_decodes_two_rust_literals_but_keeps_original_source_and_side_order() {
    let raw = format!(
        r#"thread 'tests::names' (231) panicked at src/lib.rs:13:8:
{FAILED}: request №5
  left: "\u{{1f980}}\tleft\n\"quoted\"\\"
 right: "右\nnext line"
stack backtrace:
   0: demo::check
             at src/lib.rs:13:8
note: Some details are omitted"#
    );
    let view = error(&raw);
    assert_eq!(view.text, raw);
    assert_eq!(
        view.assertion,
        Some(Assertion {
            left: "🦀\tleft\n\"quoted\"\\".into(),
            right: "右\nnext line".into(),
        })
    );
    assert_eq!(view.frames.len(), 1);
    let plain = inspect(&Message {
        text: raw,
        error: false,
        location: None,
    });
    assert_eq!(plain.assertion, None);
    assert!(plain.frames.is_empty());
}

#[test]
fn structured_debug_values_and_labeled_continuations_stop_before_notes_and_stack() {
    let raw = format!(
        "{FAILED}\n  left: Foo {{\n    left: [1, 2],\n    mark: '}}',\n}}\n right: Foo {{\n    left: [],\n}}\n    note: explanation\nstack backtrace:\n0: unknown"
    );
    let pair = error(&raw).assertion.unwrap();
    assert_eq!(pair.left, "Foo {\n    left: [1, 2],\n    mark: '}',\n}");
    assert_eq!(pair.right, "Foo {\n    left: [],\n}");
    let pair = error(&format!("thread 'x' panicked at lib.rs:1:2: {FAILED}\n  left: alpha\n    tail\n right: beta\n    tail2\nnote: hint")).assertion.unwrap();
    assert_eq!(pair.left, "alpha\n    tail");
    assert_eq!(pair.right, "beta\n    tail2");
    let pair = error(&format!(
        "{FAILED}\n  left: \"first\nsecond\"\n right: \"line\\nline\""
    ))
    .assertion
    .unwrap();
    assert_eq!(pair.left, "first\nsecond");
    assert_eq!(pair.right, "line\nline");
}

#[test]
fn conservative_pairs_never_search_across_a_gap_or_into_the_stack() {
    for body in [
        "left: 2\nright: 1".to_string(),
        "assertion `left != right` failed\nleft: 1\nright: 1".into(),
        format!("{FAILED}ish\nleft: 1\nright: 2"),
        format!("{FAILED}\nright: 1\nleft: 2"),
        format!("{FAILED}\nleft: 1\nnoise\nright: 2"),
        format!("{FAILED}\nleft: 1\nleft: 2\nright: 3"),
        format!("{FAILED}\nleft: 1\nright: 2\nright: 3"),
        format!("{FAILED}\nleft: 1\nstack backtrace:\nright: 2"),
        format!("stack backtrace:\n0: x\n{FAILED}\nleft: 1\nright: 2"),
        format!("{FAILED}\nleft: [1\nright: 2"),
        format!("{FAILED}\nleft: \nright: 2"),
        format!("{FAILED}\nleft: 1\nright: "),
    ] {
        assert!(error(&body).assertion.is_none(), "{body}");
    }
    for left in [r#""x\n""#, r#""\u{1b}[2J""#, r#""\0""#, r#""\q""#] {
        let right = if left == r#""x\n""# {
            "None"
        } else {
            r#""ok""#
        };
        let pair = error(&format!("{FAILED}\nleft: {left}\nright: {right}"))
            .assertion
            .unwrap();
        assert_eq!(pair.left, left);
        assert_eq!(pair.right, right);
    }
}

#[test]
fn short_and_full_traces_preserve_native_paths_inline_and_unresolved_frames() {
    let view = error(concat!(
        "at fake.rs:1:2\nstack backtrace:\n",
        "   0:     0x7ff645abe2 - std::backtrace::start::habc\n",
        "                               at /rustc/123/library/std/src/panic.rs:70:5\n",
        "                           core::panicking::panic_fmt\n",
        "                               at C:\\source dir\\src\\lib.rs:13:19\n",
        "   1: demo::test\n",
        "             at \x1b[32m.\\tests\\语法.rs\x1b[0m:7\n",
        "   2:    0x1 - <unknown>\n",
        "   3: test::helper at src/other.rs:3:6\n",
        "   4: entry\n",
        "note: Some details are omitted\n",
        "   5: user::output\n"
    ));
    let frames = &view.frames;
    assert_eq!(frames.len(), 6);
    assert_eq!(frames[0].label, "std::backtrace::start::habc");
    assert_eq!(
        frames[0].location,
        Some(("/rustc/123/library/std/src/panic.rs".into(), 70, 5))
    );
    assert_eq!(frames[1].label, "core::panicking::panic_fmt");
    assert_eq!(
        frames[1].location,
        Some((r"C:\source dir\src\lib.rs".into(), 13, 19))
    );
    assert_eq!(frames[2].location, Some((r".\tests\语法.rs".into(), 7, 1)));
    assert_eq!(frames[3].label, "<unknown>");
    assert!(frames[3].location.is_none());
    assert_eq!(frames[4].location, Some(("src/other.rs".into(), 3, 6)));
    assert_eq!(frames[5].location, None);
    assert_eq!(error(&view.text).frames, view.frames);
    assert_eq!(
        location(r"\\?\D:\proj\src\main.rs:7"),
        Some((r"D:\proj\src\main.rs".into(), 7, 1))
    );
}

#[test]
fn invalid_coordinates_and_unsafe_paths_never_create_a_location() {
    for at in [
        "foo.rs:0:2",
        "foo.rs:8:0",
        "foo.rs:2:4:5",
        "foo.rs:18446744073709551616:1",
        "foo.rs:-1:1",
        "foo.rs:+3:1",
        "foo.rs:3:bad",
        "foo.rs:7:",
        "foo.rs",
        "C:\\foo.rs:0:2",
        "C:relative.rs:7:8",
        "file:///src/main.rs:8:9",
        "https://example.invalid/a.rs:5:3",
        "../foo.rs:2:3",
        "src\\..\\foo.rs:2",
        r"\\server\share\foo.rs:5:4",
        "//share/foo.rs:1:1",
        "NUL.rs:1:3",
        "src/\0lib.rs:7:2",
        "src/\u{202e}lib.rs:7:2",
        "src/\x1b[5Dlib.rs:7:2",
        "\x1b]8;;file:///fake\x07src/lib.rs:7:2\x1b]8;;\x07",
    ] {
        let view = error(&format!(
            "stack backtrace:\n0: bad\n  at {at}\n  at fake.rs:1:2\n1: good\n  at main.rs:5:6"
        ));
        assert_eq!(view.frames.len(), 2, "{at:?}");
        assert!(view.frames[0].location.is_none(), "{at:?}");
        assert_eq!(view.frames[1].location, Some(("main.rs".into(), 5, 6)));
    }
    assert!(
        error("plain text\n0: not a trace\n at file.rs:1:1")
            .frames
            .is_empty()
    );
}

#[test]
fn inspection_stays_bounded_at_unicode_boundaries() {
    let long = "🦀".repeat(VALUE_BYTES / 4 + 1);
    let mut raw = format!("{FAILED}\nleft: {long}\nright: 2\nstack backtrace:\n0: {long}\n");
    for index in 1..=MAX_FRAMES {
        raw.push_str(&format!("{index}: test\n   at file.rs:{index}:1\n"));
    }
    let view = error(&raw);
    assert!(view.assertion.is_none());
    assert_eq!(view.frames.len(), MAX_FRAMES);
    assert!(view.frames[0].label.len() <= MAX_LABEL);
    assert!(view.frames[0].label.ends_with('…'));
    assert_eq!(
        view.frames.last().unwrap().location,
        Some(("file.rs".into(), MAX_FRAMES - 1, 1))
    );
    let raw = "测".repeat(MAX_TEXT / 3 + 2);
    let view = error(&raw);
    assert_eq!(view.text.len(), raw.floor_char_boundary(MAX_TEXT));
}
