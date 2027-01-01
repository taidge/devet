//! Stateful physical-line highlighting. Offsets always refer to the original
//! UTF-8 source, before the viewport expands tabs or applies horizontal clipping.
use std::ops::Range;

pub type Token = (Range<usize>, &'static str);
const PLAIN: &str = "tok-plain";
const META: &str = "tok-meta";
const KEYWORD: &str = "tok-keyword";
const COMMENT: &str = "tok-comment";
const STRING: &str = "tok-string";
const NUMBER: &str = "tok-number";
const TYPE: &str = "tok-type";
const FUNCTION: &str = "tok-fn";
const OPERATOR: &str = "tok-op";

mod fences;
mod literals;
#[cfg(test)]
mod state_tests;

use fences::Fence;
use literals::Mode;
use std::sync::Arc;

/// A saved line boundary does not borrow or retain the document. Code
/// outside multiline constructs is just a null pointer. Cloning a saved
/// state for both sides of a cache entry shares any captured delimiters.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct State(Option<Arc<Snapshot>>);

#[derive(Debug, Eq, PartialEq)]
struct Snapshot {
    language: Box<str>,
    context: Context,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct Context {
    mode: Mode,
    // Each entry is the brace depth of a JS template interpolation.
    expressions: Vec<u32>,
    fence: Option<Fence>,
}

impl State {
    pub fn in_block_comment(&self) -> bool {
        self.0.as_ref().is_some_and(|s| s.context.mode.comment())
    }

    pub fn in_string(&self) -> bool {
        self.0.as_ref().is_some_and(|s| s.context.mode.string())
    }

    pub fn in_fence(&self) -> bool {
        self.fence_language().is_some()
    }

    pub(crate) fn fence_language(&self) -> Option<&'static str> {
        self.0
            .as_ref()?
            .context
            .fence
            .as_ref()
            .map(|fence| fence.language)
    }
}

pub fn tokens(line: &str, language: &str) -> Vec<Token> {
    tokenize(line, language, &mut State::default())
}

/// Advance through one physical line. Every byte belongs to exactly one
/// token and adjacent runs of the same class are coalesced.
pub fn tokenize(line: &str, language: &str, state: &mut State) -> Vec<Token> {
    let previous = state.0.as_ref().filter(|s| s.language.as_ref() == language);
    let mut ctx = previous.map(|s| s.context.clone()).unwrap_or_default();
    let tokens = ctx.line(line, language);
    if ctx == Context::default() || language.len() > 64 {
        state.0 = None;
    } else if !previous.is_some_and(|s| s.context == ctx) {
        state.0 = Some(Arc::new(Snapshot {
            language: language.into(),
            context: ctx,
        }));
    }
    tokens
}

impl Context {
    fn line(&mut self, line: &str, mut language: &str) -> Vec<Token> {
        if language == "Markdown" {
            if let Some(fence) = &self.fence {
                // The outer grammar wins even if the inner language is
                // halfway through a comment, string or interpolation.
                if fence.closes(line) {
                    *self = Self::default();
                    return vec![(0..line.len(), META)];
                }
                language = fence.language;
            } else if self.mode == Mode::Code
                && let Some(fence) = Fence::open(line)
            {
                self.fence = Some(fence);
                return vec![(0..line.len(), META)];
            }
        }
        if line.is_empty() {
            self.mode.empty_line();
            return Vec::new();
        }
        if language == "Plain Text" {
            return vec![(0..line.len(), PLAIN)];
        }
        let mut spans: Vec<Token> = Vec::new();
        let mut at = 0;
        let first = line.len() - line.trim_start().len();
        let mut function_name = false;
        while at < line.len() {
            let s = &line[at..];
            let (len, mut class) = self.next(s, language, at == first);
            debug_assert!(len > 0);
            let end = at + len;
            let token = &line[at..end];
            if function_name && !token.starts_with(char::is_whitespace) {
                if !matches!(class, STRING | COMMENT | META)
                    && (token.starts_with(char::is_alphabetic) || token.starts_with('_'))
                {
                    class = FUNCTION;
                }
                function_name = false;
            }
            if class == KEYWORD && matches!(token, "fn" | "def" | "function" | "func") {
                function_name = true;
            }
            if let Some((range, prev)) = spans.last_mut()
                && *prev == class
            {
                range.end = end;
            } else {
                spans.push((at..end, class));
            }
            at = end;
        }
        spans
    }

    fn next(&mut self, s: &str, lang: &str, first: bool) -> (usize, &'static str) {
        if self.mode != Mode::Code {
            return self.resume(s, 0, lang);
        }
        let ch = s.chars().next().unwrap();
        if ch.is_whitespace() {
            return (s.len() - s.trim_start().len(), PLAIN);
        }
        let markup = matches!(lang, "HTML" | "XML" | "Markdown");
        if markup && s.starts_with("<!--") {
            self.mode = Mode::HtmlComment;
            return self.resume(s, 4, lang);
        }
        if lang == "Markdown" {
            return match ch {
                '#' if first => (s.len(), KEYWORD),
                '>' if first => (s.len(), COMMENT),
                '`' => {
                    let width = s.bytes().take_while(|&c| c == b'`').count();
                    let len = s[width..]
                        .find(&s[..width])
                        .map_or(s.len(), |i| i + width * 2);
                    (len, STRING)
                }
                '*' | '_' | '[' | ']' | '(' | ')' | '!' => (1, OPERATOR),
                _ => (ch.len_utf8(), PLAIN),
            };
        }
        let hash_comment = matches!(lang, "Python" | "TOML" | "YAML" | "Shell");
        if hash_comment && ch == '#'
            || lang == "SQL" && s.starts_with("--")
            || !hash_comment && !markup && !matches!(lang, "CSS" | "SQL") && s.starts_with("//")
        {
            return (s.len(), COMMENT);
        }
        if !hash_comment && !markup && s.starts_with("/*") {
            self.mode = Mode::Block(1);
            return self.resume(s, 2, lang);
        }
        if let Some(depth) = self.expressions.last_mut() {
            match ch {
                '{' => *depth = depth.saturating_add(1),
                '}' if *depth <= 1 => {
                    self.expressions.pop();
                    self.mode = Mode::Template;
                }
                '}' => *depth -= 1,
                _ => (),
            }
            if matches!(ch, '{' | '}') {
                return (1, PLAIN);
            }
        }
        if lang == "Rust" && ch == '\'' {
            // A lifetime ends after the identifier; a char has a closing quote.
            let name = identifier(&s[1..]);
            if name > 0 && !s[1 + name..].starts_with('\'') {
                return (1 + name, META);
            }
        }
        if let Some((prefix, mode)) = literals::open(s, lang) {
            self.mode = mode;
            let (len, class) = self.resume(s, prefix, lang);
            if matches!(lang, "JSON" | "YAML" | "TOML") && self.mode == Mode::Code {
                let after = s[len..].trim_start();
                if after.starts_with(if lang == "TOML" { '=' } else { ':' }) {
                    return (len, META);
                }
            }
            return (len, class);
        }
        if first {
            // Do not swallow comments and string literals after directives.
            if lang == "Rust" && (s.starts_with("#[") || s.starts_with("#![")) {
                return (if s.starts_with("#!") { 2 } else { 1 }, META);
            }
            if matches!(lang, "C" | "C++" | "C#") && ch == '#' || lang == "Python" && ch == '@' {
                return (1 + identifier(&s[1..]), META);
            }
            if lang == "TOML" && ch == '[' {
                let marker = if s.starts_with("[[") { "]]" } else { "]" };
                if let Some(i) = s[marker.len()..].find(marker)
                    && !s[marker.len()..marker.len() + i].contains(['"', '\'', '#', '['])
                {
                    return (i + 2 * marker.len(), META);
                }
            }
        }
        if ch.is_ascii_digit() {
            return (number(s), NUMBER);
        }
        if ch.is_alphabetic() || ch == '_' {
            let len = identifier(s);
            let after = &s[len..];
            let word = &s[..len];
            if lang == "Rust" && after.starts_with('!') && !after.starts_with("!=") {
                return (len + 1, FUNCTION);
            }
            return (len, word_class(word, after.trim_start(), lang));
        }
        if "+-*/%!=<>&|^~?:.@#$".contains(ch) {
            return (1, OPERATOR);
        }
        (ch.len_utf8(), PLAIN)
    }
}

fn identifier(s: &str) -> usize {
    s.find(|c: char| !(c.is_alphanumeric() || c == '_'))
        .unwrap_or(s.len())
}

fn number(s: &str) -> usize {
    let bytes = s.as_bytes();
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'.' if bytes.get(i + 1).is_some_and(u8::is_ascii_digit) => (),
            b'+' | b'-'
                if matches!(bytes[i - 1], b'e' | b'E')
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) =>
            {
                ()
            }
            b'_' | b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => (),
            _ => break,
        }
        i += 1;
    }
    i
}

fn word_class(word: &str, after: &str, lang: &str) -> &'static str {
    if lang == "TOML" && after.starts_with(['=', '.'])
        || matches!(lang, "YAML" | "CSS") && after.starts_with(':')
        || matches!(lang, "XML" | "HTML") && after.starts_with('=')
    {
        return META;
    }
    if matches!(word, "true" | "false" | "null") {
        return KEYWORD;
    }
    if matches!(lang, "TOML" | "JSON" | "YAML" | "CSS" | "XML" | "HTML") {
        return PLAIN;
    }
    if lang == "SQL" {
        const SQL: &[&str] = &[
            "select", "from", "where", "join", "inner", "left", "right", "outer", "on", "as",
            "limit", "offset", "order", "group", "by", "and", "or", "not", "null", "is", "in",
            "insert", "into", "values", "update", "set", "delete", "create", "table", "drop",
        ];
        if SQL.iter().any(|kw| kw.eq_ignore_ascii_case(word)) {
            return KEYWORD;
        }
    }
    const COMMON: &[&str] = &[
        "as", "async", "await", "break", "const", "continue", "else", "enum", "for", "if", "in",
        "let", "return", "static", "struct", "type", "while", "yield",
    ];
    const RUST: &[&str] = &[
        "crate", "dyn", "extern", "fn", "impl", "loop", "match", "mod", "move", "mut", "pub",
        "ref", "self", "super", "trait", "unsafe", "use", "where", "union",
    ];
    const OTHER: &[&str] = &[
        "and",
        "case",
        "catch",
        "class",
        "def",
        "default",
        "do",
        "done",
        "elif",
        "except",
        "export",
        "extends",
        "False",
        "fi",
        "final",
        "finally",
        "from",
        "func",
        "function",
        "go",
        "import",
        "interface",
        "is",
        "lambda",
        "new",
        "nil",
        "None",
        "not",
        "of",
        "or",
        "package",
        "pass",
        "private",
        "public",
        "raise",
        "range",
        "switch",
        "then",
        "this",
        "throw",
        "True",
        "try",
        "undefined",
        "var",
        "with",
    ];
    if COMMON.contains(&word) || (if lang == "Rust" { RUST } else { OTHER }).contains(&word) {
        return KEYWORD;
    }
    const TYPES: &[&str] = &[
        "bool", "char", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32",
        "i64", "i128", "isize", "f32", "f64", "int", "float", "double", "void", "string", "number",
        "boolean",
    ];
    if TYPES.contains(&word) || word.starts_with(char::is_uppercase) {
        TYPE
    } else if after.starts_with('(') {
        FUNCTION
    } else {
        PLAIN
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(line: &str, lang: &str) -> Vec<Token> {
        let spans = tokens(line, lang);
        let mut cursor = 0;
        let mut previous = "";
        for (range, name) in &spans {
            assert_eq!(range.start, cursor);
            assert!(!line[range.clone()].is_empty());
            assert_ne!(*name, previous);
            cursor = range.end;
            previous = *name;
        }
        assert_eq!(cursor, line.len());
        spans
    }

    #[test]
    fn rust_lifetimes_strings_and_comments() {
        let line = r##"pub fn 看<'a>(x: &'a str) { println!(r#"//好"#, '界', 42u8); } // 注释"##;
        let spans = check(line, "Rust");
        let values = spans
            .iter()
            .map(|(r, cls)| (&line[r.clone()], *cls))
            .collect::<Vec<_>>();
        for pair in [
            ("pub", KEYWORD),
            ("看", FUNCTION),
            ("'a", META),
            ("str", TYPE),
            ("println!", FUNCTION),
            (r##"r#"//好"#"##, STRING),
            ("'界'", STRING),
            ("42u8", NUMBER),
            ("// 注释", COMMENT),
        ] {
            assert!(values.contains(&pair), "{values:?}");
        }
        assert_eq!(
            tokens("1..9", "Rust"),
            [(0..1, NUMBER), (1..3, OPERATOR), (3..4, NUMBER)]
        );
    }

    #[test]
    fn spans_cover_unicode_and_incomplete_input() {
        for lang in [
            "Rust",
            "Python",
            "JSON",
            "Markdown",
            "TOML",
            "SQL",
            "JavaScript",
            "Plain Text",
        ] {
            for line in [
                "",
                "  \t",
                "αβ 👨‍💻= 12",
                "'xyz",
                "/* 未完",
                "r###\"👌",
                "\"a\\\"b\"",
            ] {
                check(line, lang);
            }
        }
        assert_eq!(tokens("fn run() {}", "Plain Text"), [(0..11, PLAIN)]);
    }

    #[test]
    fn data_and_documentation() {
        assert_eq!(tokens("# Title", "Markdown"), [(0..7, KEYWORD)]);
        assert_eq!(tokens("[lib]", "TOML"), [(0..5, META)]);
        assert_eq!(tokens("key = 1 # note", "TOML")[0], (0..3, META));
        assert_eq!(tokens(r#"{"x":"hi"}"#, "JSON")[1], (1..4, META));
        assert_eq!(tokens("def run():", "Python")[2], (4..7, FUNCTION));
        assert_eq!(tokens("SeLeCt x", "SQL")[0], (0..6, KEYWORD));
    }
}
