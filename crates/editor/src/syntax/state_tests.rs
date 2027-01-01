use super::*;

fn scan<'a>(s: &'a str, language: &str, state: &mut State) -> Vec<(&'a str, &'static str)> {
    let mut last = 0;
    let mut previous = "";
    let result = tokenize(s, language, state)
        .into_iter()
        .map(|(range, kind)| {
            assert_eq!(range.start, last);
            assert!(!range.is_empty());
            assert_ne!(previous, kind);
            previous = kind;
            last = range.end;
            (&s[range], kind)
        })
        .collect();
    assert_eq!(last, s.len());
    result
}

#[test]
fn captured_state_is_compact_shareable_and_resets_on_language_change() {
    fn shared<T: Send + Sync + Clone + Eq + 'static>() {}
    shared::<State>();
    assert_eq!(std::mem::size_of::<State>(), std::mem::size_of::<usize>());
    let mut s = State::default();
    scan("/* 🙂", "Rust", &mut s);
    let before = s.clone();
    assert_eq!(scan("while {", "Rust", &mut s), [("while {", COMMENT)]);
    assert_eq!(s, before);
    assert_eq!(scan("while {", "Python", &mut s)[0], ("while", KEYWORD));
    assert_eq!(s, State::default());
    assert!(before.in_block_comment());
}

#[test]
fn nested_rust_comments_resume_after_inner_closer_and_empty_lines() {
    let mut s = State::default();
    let first = scan("#[test] /* outer", "Rust", &mut s);
    assert_eq!(first.last(), Some(&("/* outer", COMMENT)));
    let outer = s.clone();
    scan("/* next", "Rust", &mut s);
    assert_ne!(s, outer);
    assert!(s.in_block_comment());
    assert!(scan("", "Rust", &mut s).is_empty());
    assert_eq!(scan("*/ }", "Rust", &mut s), [("*/ }", COMMENT)]);
    assert_eq!(s, outer);
    let tokens = scan("*/ fn go() { /* end */ }", "Rust", &mut s);
    assert_eq!(tokens[0], ("*/", COMMENT));
    assert!(tokens.contains(&("go", FUNCTION)));
    assert_eq!(s, State::default());
    for language in ["C", "C++", "C#", "JavaScript", "CSS", "Go"] {
        assert_eq!(
            scan("/* /* */ 3", language, &mut s)[0],
            ("/* /* */", COMMENT)
        );
        assert_eq!(s, State::default());
    }
}

#[test]
fn rust_raw_byte_char_and_lifetime_delimiters_do_not_collide() {
    let mut s = State::default();
    let row = scan(
        r####"fn f<'a>(x: &'a str) { 'label: loop { b'}'; '界'; br###"裸"####,
        "Rust",
        &mut s,
    );
    for expected in [
        ("'a", META),
        ("'label", META),
        ("b'}'", STRING),
        ("'界'", STRING),
    ] {
        assert!(row.contains(&expected), "{row:?}");
    }
    assert!(s.in_string());
    assert_eq!(scan("\"## // /*", "Rust", &mut s), [("\"## // /*", STRING)]);
    let row = scan("\"###; b\"\\\"{", "Rust", &mut s);
    assert_eq!(row[0], ("\"###", STRING));
    assert!(s.in_string());
    assert_eq!(
        scan("}\"; // done", "Rust", &mut s).last(),
        Some(&("// done", COMMENT))
    );
    assert_eq!(s, State::default());
    let hashes = "#".repeat(255);
    scan(&format!("cr{hashes}\"body"), "Rust", &mut s);
    assert!(s.in_string());
    scan(&format!("\"{hashes}"), "Rust", &mut s);
    assert_eq!(s, State::default());
    scan(&format!("r#{hashes}\"invalid"), "Rust", &mut s);
    assert_eq!(s, State::default());
}

#[test]
fn cpp_custom_terminator_go_literal_and_csharp_verbatim() {
    let mut s = State::default();
    for (language, first, non_end, close, code) in [
        (
            "C++",
            "auto x = u8R\"tag(text",
            ")Tag\" //",
            ")tag\"",
            "return",
        ),
        ("C++", "R\"(text", "*/ \"", ")\"", "return"),
        ("Go", "x := `abc", "/* } \\", "\\`", "return"),
        ("C#", "var t = $@\"abc", "x \"\" //", "\"", "return"),
        (
            "C#",
            "var t = \"\"\"\"abc",
            "x \"\"\" //",
            "\"\"\"\"",
            "return",
        ),
        ("Java", "\"\"\"", "/* x \"\"", "\"\"\"", "return"),
        ("SQL", "$text$ {", "$other$ --", "$text$", "SELECT"),
        ("SQL", "SELECT 'don''t", "-- )", "'", "FROM"),
        ("SQL", "SELECT '''foo", "-- )", "'''", "FROM"),
    ] {
        scan(first, language, &mut s);
        assert!(s.in_string(), "{first}");
        assert_eq!(scan(non_end, language, &mut s), [(non_end, STRING)]);
        let line = format!("{close}; {code}");
        let row = scan(&line, language, &mut s);
        assert_eq!(row[0], (close, STRING), "{language}");
        assert_eq!(row.last(), Some(&(code, KEYWORD)));
        assert_eq!(s, State::default(), "{language}");
    }
}

#[test]
fn javascript_nested_templates_expose_only_expression_braces() {
    for language in ["JavaScript", "TypeScript", "JSX", "TSX"] {
        let mut s = State::default();
        let mut braces = String::new();
        for (line, inside) in [
            ("const v = `escaped \\${ raw {", true),
            ("${foo({ x: '}', y: `nest ${", false),
            ("/* } */ { nested: 1 }", false),
            ("} more` }) } tail", true),
            ("}`; const n = 1;", false),
        ] {
            for (word, kind) in scan(line, language, &mut s) {
                if !matches!(kind, STRING | COMMENT) {
                    braces.extend(word.chars().filter(|ch| matches!(*ch, '{' | '}')));
                }
            }
            assert_eq!(s.in_string(), inside, "{line}");
        }
        assert_eq!(braces, "{{{{}}}}", "{language}");
        assert_eq!(s, State::default());
    }
}

#[test]
fn comments_inside_interpolations_suspend_and_resume_matching() {
    let mut s = State::default();
    scan("`A${a /* b", "TypeScript", &mut s);
    assert!(s.in_block_comment());
    assert_eq!(scan("} }", "TypeScript", &mut s), [("} }", COMMENT)]);
    let result = scan("*/ + f() }B`", "TypeScript", &mut s);
    assert!(result.contains(&("f", FUNCTION)));
    assert_eq!(result.last(), Some(&("B`", STRING)));
    assert_eq!(s, State::default());
    scan(&"`${".repeat(4_000), "TypeScript", &mut s);
    assert!(s.0.as_ref().unwrap().context.expressions.len() <= 64);
}

#[test]
fn ordinary_incomplete_quotes_stay_local_except_explicit_line_splices() {
    let mut s = State::default();
    for language in [
        "C", "C++", "Go", "C#", "Java", "Python", "JSX", "JSON", "TOML",
    ] {
        scan("\"incomplete", language, &mut s);
        assert_eq!(s, State::default(), "{language}");
    }
    for language in ["Python", "TypeScript", "C", "C++"] {
        scan("\"line\\", language, &mut s);
        assert!(s.in_string());
        assert_eq!(scan("two\" 1", language, &mut s)[0], ("two\"", STRING));
        assert_eq!(s, State::default());
        scan("\"line\\", language, &mut s);
        scan("", language, &mut s);
        assert_eq!(s, State::default());
        scan("\"line\\\\", language, &mut s);
        assert_eq!(s, State::default());
    }
}

#[test]
fn python_toml_and_markup_cross_physical_lines() {
    let mut s = State::default();
    for (language, first, close) in [
        ("Python", "x = fr'''α", "'''"),
        ("Python", "\"\"\"中", "\"\"\""),
        ("TOML", "[ \"\"\" ]", "\"\"\"\""),
        ("TOML", "x = '''", "'''"),
    ] {
        scan(first, language, &mut s);
        assert!(s.in_string());
        assert_eq!(scan("} # )", language, &mut s), [("} # )", STRING)]);
        let line = format!("\\x{close} # ok");
        assert_eq!(
            scan(&line, language, &mut s).last(),
            Some(&("# ok", COMMENT))
        );
        assert_eq!(s, State::default());
    }
    for language in ["XML", "HTML"] {
        scan("<doc><!--", language, &mut s);
        assert!(s.in_block_comment());
        assert_eq!(
            scan("/* --> <t/>", language, &mut s)[0],
            ("/* -->", COMMENT)
        );
        scan("<![CDATA[", language, &mut s);
        assert!(s.in_string());
        scan("// ]]> </doc>", language, &mut s);
        assert_eq!(s, State::default());
    }
}

#[test]
fn markdown_closure_ignores_inner_state_and_requires_matching_fence() {
    let mut s = State::default();
    scan("  ````RuSt ignore", "Markdown", &mut s);
    assert!(s.in_fence());
    assert_eq!(s.fence_language(), Some("Rust"));
    let row = scan("fn run() { /*", "Markdown", &mut s);
    assert!(row.contains(&("run", FUNCTION)));
    assert!(s.in_block_comment());
    for line in ["```", "~~~~", "```` text", "    ````", ""] {
        scan(line, "Markdown", &mut s);
        assert!(s.in_fence() && s.in_block_comment());
    }
    assert_eq!(scan(" ````` ", "Markdown", &mut s), [(" ````` ", META)]);
    assert_eq!(s, State::default());
    assert_eq!(scan("# Title", "Markdown", &mut s), [("# Title", KEYWORD)]);
    scan("~~~{.py}", "Markdown", &mut s);
    assert_eq!(s.fence_language(), Some("Python"));
    scan("'''", "Markdown", &mut s);
    assert!(s.in_string());
    scan("~~~", "Markdown", &mut s);
    assert_eq!(s, State::default());
    scan("```mystery", "Markdown", &mut s);
    assert_eq!(scan("/* {", "Markdown", &mut s), [("/* {", PLAIN)]);
}
