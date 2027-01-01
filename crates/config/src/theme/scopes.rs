//! TextMate settings projected onto the token classes emitted by Devet.
//! A class can represent several grammar leaves (e.g. line/block comments).
//! These are alternative probes, never invented ancestors of each other.
use super::{Ink, color, wildcard};
use serde_json::Value;
use std::sync::Arc;

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct Rules(Arc<[Rule]>);

#[derive(Debug, Eq, PartialEq)]
struct Rule {
    selector: Selector,
    paint: Paint,
}

#[derive(Debug, Eq, PartialEq)]
enum Selector {
    Group(&'static [&'static str]),
    Scope(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Paint {
    fg: Option<super::Rgba>,
    font: Option<Ink>,
}

fn font_style(text: &str) -> Option<Ink> {
    let mut font = Ink::default();
    for part in text.split_whitespace() {
        match part {
            "bold" => font.bold = true,
            "italic" => font.italic = true,
            "underline" => font.underline = true,
            "strikethrough" => font.strike = true,
            "none" if text.trim() == "none" => (),
            _ => return None,
        }
    }
    // An explicit empty string removes all inherited font attributes.
    Some(font)
}

impl Paint {
    fn read(value: &Value) -> Option<Self> {
        let fg = value
            .as_str()
            .or_else(|| value.get("foreground")?.as_str())
            .and_then(color);
        let font = value
            .get("fontStyle")
            .and_then(Value::as_str)
            .and_then(font_style);
        (fg.is_some() || font.is_some()).then_some(Self { fg, font })
    }
}

// These are the editor classes corresponding to the seven named scope
// groups. In particular, the keywords group excludes keyword.operator.
const GROUPS: &[(&str, &[&str])] = &[
    ("comments", &["tok-comment"]),
    ("strings", &["tok-string"]),
    ("keywords", &["tok-keyword"]),
    ("numbers", &["tok-number"]),
    ("types", &["tok-type"]),
    ("functions", &["tok-fn", "tok-macro"]),
    (
        "variables",
        &[
            "tok-variable",
            "tok-property",
            "tok-parameter",
            "tok-constant",
        ],
    ),
];

fn push(rules: &mut Vec<Rule>, selectors: &str, paint: Paint) {
    for s in selectors.split([',', '|']).map(str::trim) {
        let s = s
            .strip_prefix("L:")
            .or_else(|| s.strip_prefix("R:"))
            .unwrap_or(s)
            .trim();
        if !s.is_empty() && s.len() <= 1024 {
            rules.push(Rule {
                selector: Selector::Scope(s.to_owned()),
                paint,
            });
        }
    }
}

impl Rules {
    pub(super) fn read(sections: &[&Value]) -> Self {
        let mut rules = Vec::new();
        for section in sections {
            for &(group, classes) in GROUPS {
                if let Some(paint) = section.get(group).and_then(Paint::read) {
                    rules.push(Rule {
                        selector: Selector::Group(classes),
                        paint,
                    });
                }
            }
            for entry in section["textMateRules"].as_array().into_iter().flatten() {
                let Some(paint) = entry.get("settings").and_then(Paint::read) else {
                    continue;
                };
                match entry.get("scope") {
                    Some(Value::String(s)) => push(&mut rules, s, paint),
                    Some(Value::Array(items)) => {
                        for s in items.iter().filter_map(Value::as_str) {
                            push(&mut rules, s, paint);
                        }
                    }
                    None => push(&mut rules, "*", paint),
                    _ => (),
                }
            }
        }
        Self(rules.into())
    }

    pub(super) fn resolve(&self, language: &str, class: &str, mut ink: Ink) -> Ink {
        if self.0.is_empty() {
            return ink;
        }
        let mut scopes = None;
        let mut fg_score = None;
        let mut font_score = None;
        for rule in self.0.iter() {
            let score = match &rule.selector {
                Selector::Group(classes) if classes.contains(&class) => (3, 1, 0, 0, 0),
                Selector::Group(_) => continue,
                Selector::Scope(s) => {
                    let scopes = scopes.get_or_insert_with(|| Scopes::new(language, class));
                    let Some(score) = scopes.score(s) else {
                        continue;
                    };
                    score
                }
            };
            // A rule may set just one property. On equal specificity the
            // last declaration of that property wins.
            if let Some(fg) = rule.paint.fg
                && Some(score) >= fg_score
            {
                ink.fg = Some(fg);
                fg_score = Some(score);
            }
            if let Some(font) = rule.paint.font
                && Some(score) >= font_score
            {
                ink = Ink { fg: ink.fg, ..font };
                font_score = Some(score);
            }
        }
        ink
    }
}

fn grammar(language: &str) -> (&str, &str) {
    match language {
        "javascript" | "js" => ("source", "js"),
        "typescript" | "ts" => ("source", "ts"),
        "javascriptreact" | "jsx" => ("source", "js.jsx"),
        "typescriptreact" | "tsx" => ("source", "tsx"),
        "python" | "py" => ("source", "python"),
        "csharp" | "cs" => ("source", "cs"),
        "shellscript" | "bash" => ("source", "shell"),
        "html" => ("text", "html.basic"),
        "markdown" => ("text", "html.markdown"),
        "xml" => ("text", "xml"),
        "plaintext" | "" => ("text", "plain"),
        _ if language.len() <= 64 => ("source", language),
        _ => ("text", "plain"),
    }
}

fn leaves(class: &str) -> &'static [&'static str] {
    match class {
        "tok-keyword" => &[
            "keyword.control",
            "keyword",
            "storage.type",
            "storage.modifier",
            "constant.language",
        ],
        "tok-op" => &["keyword.operator", "punctuation.separator"],
        "tok-comment" => &[
            "comment",
            "comment.line",
            "comment.block",
            "comment.block.documentation",
            "punctuation.definition.comment",
        ],
        "tok-string" => &[
            "string",
            "string.quoted",
            "string.quoted.single",
            "string.quoted.double",
            "string.quoted.other",
        ],
        "tok-number" => &[
            "constant.numeric",
            "constant.numeric.integer",
            "constant.numeric.float",
        ],
        "tok-type" => &[
            "entity.name.type",
            "entity.name.class",
            "support.type",
            "support.class",
        ],
        "tok-fn" => &["entity.name.function", "support.function"],
        "tok-meta" => &[
            "meta.attribute",
            "entity.name.decorator",
            "entity.name.label",
        ],
        "tok-variable" => &[
            "variable.other",
            "variable.other.readwrite",
            "entity.name.variable",
        ],
        "tok-property" => &["variable.other.property", "support.variable.property"],
        "tok-parameter" => &["variable.parameter", "variable.parameter.function"],
        "tok-constant" => &[
            "variable.other.constant",
            "constant.language",
            "constant.other",
            "variable.other.enummember",
        ],
        "tok-macro" => &[
            "entity.name.function.macro",
            "entity.name.function.preprocessor",
            "support.macro",
        ],
        _ => &[],
    }
}

fn special(language: &str, class: &str) -> &'static [&'static str] {
    match (language, class) {
        ("markdown", "tok-keyword") => &["markup.heading", "entity.name.section"],
        ("markdown", "tok-comment") => &["markup.quote"],
        ("markdown", "tok-string") => &["markup.inline.raw"],
        ("markdown", "tok-meta") => &["markup.fenced_code.block"],
        ("html" | "xml", "tok-meta") => &["entity.other.attribute-name"],
        ("json" | "jsonc", "tok-meta") => &[
            "support.type.property-name",
            "meta.structure.dictionary.key",
        ],
        ("toml" | "yaml", "tok-meta") => &["entity.name.tag", "support.type.property-name"],
        ("rust", "tok-meta") => &["storage.modifier.lifetime", "meta.attribute.outer"],
        ("rust", "tok-fn") => &["entity.name.function.macro"],
        ("rust", "tok-string") => &[
            "string.quoted.raw",
            "string.quoted.byte",
            "constant.character",
        ],
        ("javascript" | "typescript" | "javascriptreact" | "typescriptreact", "tok-string") => {
            &["string.template"]
        }
        ("python" | "shellscript" | "toml" | "yaml", "tok-comment") => {
            &["comment.line.number-sign"]
        }
        ("sql", "tok-comment") => &["comment.line.double-dash"],
        ("html" | "xml" | "css", "tok-comment") => &[],
        (_, "tok-comment") => &["comment.line.double-slash", "comment.line.documentation"],
        _ => &[],
    }
}

struct Scopes {
    roots: Vec<String>,
    parents: Vec<String>,
    leaves: Vec<String>,
}

fn matches(selector: &str, scope: &str) -> bool {
    if selector.contains('*') {
        wildcard(selector, scope)
    } else {
        scope
            .strip_prefix(selector)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
    }
}

// Leaf specificity first, then the number and detail of required parents.
type Score = (u8, usize, usize, usize, usize);

impl Scopes {
    fn new(language: &str, class: &str) -> Self {
        let (prefix, suffix) = grammar(language);
        let mut roots = vec![format!("{prefix}.{suffix}")];
        let mut suffixes = vec![suffix];
        if !language.is_empty() && language.len() <= 64 && suffix != language {
            roots.push(format!("{prefix}.{language}"));
            suffixes.push(language);
        }
        match language {
            "javascriptreact" | "jsx" => suffixes.extend(["jsx", "js"]),
            "typescriptreact" | "tsx" => suffixes.push("ts"),
            "html" => suffixes.push("html"),
            "markdown" => suffixes.push("markdown"),
            _ => (),
        }
        let expand = |scopes: &[&str]| {
            let mut result = Vec::with_capacity(scopes.len() * suffixes.len());
            for scope in scopes {
                for suffix in &suffixes {
                    result.push(format!("{scope}.{suffix}"));
                }
            }
            result
        };
        let parents = expand(match class {
            "tok-fn" | "tok-parameter" => &["meta.function"],
            "tok-type" => &["meta.type"],
            "tok-property" => &["meta.object"],
            "tok-macro" => &["meta.macro"],
            _ => &[],
        });
        let mut leaves = expand(leaves(class));
        leaves.extend(expand(special(language, class)));
        Self {
            roots,
            parents,
            leaves,
        }
    }

    fn layer(&self, selector: &str, start: u8) -> Option<u8> {
        let any = |list: &[String]| list.iter().any(|s| matches(selector, s));
        if start <= 1 && any(&self.roots) {
            Some(1)
        } else if start <= 2 && any(&self.parents) {
            Some(2)
        } else if start <= 3 && (selector == "*" || any(&self.leaves)) {
            Some(3)
        } else {
            None
        }
    }

    fn score(&self, selector: &str) -> Option<Score> {
        let mut last = 0;
        let mut target = "";
        let mut parents = 0;
        let mut detail = 0;
        let mut exclude = false;
        for term in selector.split_whitespace() {
            if term == "-" {
                exclude = true;
                continue;
            }
            if let Some(negative) = term.strip_prefix('-').or_else(|| exclude.then_some(term)) {
                if self.layer(negative, 1).is_some() {
                    return None;
                }
                exclude = false;
                continue;
            }
            last = self.layer(term, last + 1)?;
            if !target.is_empty() {
                parents += 1;
                detail += target.len();
            }
            target = term;
        }
        if last == 0 || exclude {
            return None;
        }
        let literal = target.split('.').filter(|part| !part.contains('*')).count();
        let chars = target.bytes().filter(|&b| b != b'*').count();
        Some((
            if target == "*" { 0 } else { last },
            literal,
            chars,
            parents,
            detail,
        ))
    }
}
