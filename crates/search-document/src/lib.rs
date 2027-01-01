//! Shared .code-search document format. All ranges use UTF-8 byte offsets.
use serde::{Deserialize, Serialize};
use std::{ops::Range, path::Path};

const EXTENSION: &str = ".code-search";

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub query: String,
    pub include: String,
    pub exclude: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
    pub use_ignores: bool,
    pub context: usize,
    pub details: bool,
    pub only_open: bool,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            query: String::new(),
            include: String::new(),
            exclude: String::new(),
            case_sensitive: false,
            whole_word: false,
            regex: false,
            use_ignores: true,
            context: 0,
            details: false,
            only_open: false,
        }
    }
}

impl Config {
    fn inferred_details(&self) -> bool {
        !self.include.is_empty() || !self.exclude.is_empty() || !self.use_ignores
    }

    /// Complete LF header, including the empty line before the results.
    pub fn header(&self) -> String {
        let query = self
            .query
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\\', "\\\\")
            .replace('\n', "\\n");
        let mut lines = vec![format!("# Query: {query}")];
        let flags = [
            (self.case_sensitive, "CaseSensitive"),
            (self.whole_word, "WordMatch"),
            (self.regex, "RegExp"),
            (self.only_open, "OpenEditors"),
            (!self.use_ignores, "IgnoreExcludeSettings"),
        ]
        .into_iter()
        .filter_map(|(on, name)| on.then_some(name))
        .collect::<Vec<_>>();
        if !flags.is_empty() {
            lines.push(format!("# Flags: {}", flags.join(" ")));
        }
        for (key, value) in [("Including", &self.include), ("Excluding", &self.exclude)] {
            if !value.is_empty() {
                // A pasted line break in a glob must not add directives.
                lines.push(format!("# {key}: {}", value.replace(['\r', '\n'], " ")));
            }
        }
        if self.context != 0 {
            lines.push(format!("# ContextLines: {}", self.context));
        }
        if self.details != self.inferred_details() {
            lines.push(format!("# ShowIncludesExcludes: {}", self.details));
        }
        lines.join("\n") + "\n\n"
    }
}

fn unescape(text: &str) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            out.push(match chars.next() {
                Some('n') => '\n',
                Some('\\') => '\\',
                _ => return Err("Invalid escape in search query".into()),
            });
        } else {
            out.push(c);
        }
    }
    Ok(out)
}

fn split_line(text: &str) -> Option<(&str, &str)> {
    let i = text.find(['\r', '\n'])?;
    let n = if text[i..].starts_with("\r\n") { 2 } else { 1 };
    Some((&text[..i], &text[i + n..]))
}

/// Borrow the untouched result body. Missing or ambiguous headers are not
/// guessed, so a malformed file can still be edited as ordinary source.
pub fn parse(text: &str) -> Result<(Config, &str), String> {
    let mut rest = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut config = Config::default();
    let mut query = false;
    let mut details = None;
    while let Some((line, tail)) = split_line(rest) {
        if line.is_empty() {
            if !query {
                return Err("Missing search query".into());
            }
            config.details = details.unwrap_or_else(|| config.inferred_details());
            return Ok((config, tail));
        }
        let (key, value) = line
            .strip_prefix("# ")
            .and_then(|s| s.split_once(": "))
            .ok_or("Invalid search document header")?;
        match key {
            "Query" if query => return Err("Duplicate search query".into()),
            "Query" => {
                config.query = unescape(value)?;
                query = true;
            }
            "Including" => config.include = value.to_owned(),
            "Excluding" => config.exclude = value.to_owned(),
            "ContextLines" => {
                config.context = value.trim().parse().map_err(|_| "Invalid context count")?
            }
            "ShowIncludesExcludes" => {
                details = Some(value.parse().map_err(|_| "Invalid details flag")?)
            }
            "Flags" => {
                for flag in value.split_whitespace() {
                    match flag {
                        "CaseSensitive" => config.case_sensitive = true,
                        "WordMatch" => config.whole_word = true,
                        "RegExp" => config.regex = true,
                        "OpenEditors" => config.only_open = true,
                        "IgnoreExcludeSettings" => config.use_ignores = false,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        rest = tail;
    }
    Err("Missing blank line after search header".into())
}

pub fn is_search(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        let bytes = name.as_encoded_bytes();
        bytes[bytes.len().saturating_sub(EXTENSION.len())..]
            .eq_ignore_ascii_case(EXTENSION.as_bytes())
    })
}

pub fn suggest_name(query: &str) -> String {
    let mut name = String::new();
    let mut replaced = false;
    for c in query.chars() {
        let keep = c.is_ascii_alphanumeric() || matches!(c, '-' | ' ' | '_');
        if keep || !replaced {
            name.push(if keep { c } else { '_' });
        }
        replaced = !keep;
        if name.len() == 200 {
            break;
        }
    }
    if name.trim().is_empty() {
        name = "Search".into();
    }
    name + EXTENSION
}

/// Return complete file groups in document order, with their separators.
/// A blank line can also occur *within* a group between context fragments.
/// The summary and warnings are never file groups.
pub fn result_blocks(text: &str, selections: &[Range<usize>]) -> Vec<Range<usize>> {
    let mut selections: Vec<_> = selections
        .iter()
        .filter(|r| text.get((*r).clone()).is_some())
        .collect();
    selections.sort_unstable_by_key(|r| r.start);
    let mut output = Vec::new();
    let mut first = 0;
    let mut record = |range: Range<usize>| {
        while let Some(r) = selections.get(first) {
            if r.end > range.start || r.start == range.start {
                if r.start < range.end || (r.is_empty() && range.end == text.len()) {
                    output.push(range);
                }
                break;
            }
            first += 1;
        }
    };
    let mut start = None;
    let mut rest = text;
    while !rest.is_empty() {
        let offset = text.len() - rest.len();
        let (line, tail) = split_line(rest).unwrap_or((rest, ""));
        if !line.is_empty() && !line.starts_with([' ', '\t']) {
            if let Some(at) = start.take() {
                record(at..offset);
            }
            if line.ends_with(':') {
                start = Some(offset);
            }
        }
        rest = tail;
    }
    if let Some(at) = start {
        record(at..text.len());
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_and_flags_round_trip_with_the_original_body() {
        let config = Config {
            query: "猫\\d+\n🦀".into(),
            regex: true,
            case_sensitive: true,
            whole_word: true,
            use_ignores: false,
            only_open: true,
            details: true,
            include: "src/**".into(),
            exclude: "*.md".into(),
            context: 2,
        };
        let header = config.header();
        assert_eq!(
            header,
            "# Query: 猫\\\\d+\\n🦀\n# Flags: CaseSensitive WordMatch RegExp OpenEditors IgnoreExcludeSettings\n# Including: src/**\n# Excluding: *.md\n# ContextLines: 2\n\n"
        );
        let body = "file:\r\n  4: hello\n\r";
        for eol in ["\n", "\r\n", "\r"] {
            let raw = format!("\u{feff}{}{body}", header.replace('\n', eol));
            assert_eq!(parse(&raw).unwrap(), (config.clone(), body));
        }
        assert_eq!(Config::default().header(), "# Query: \n\n");
        for config in [
            Config {
                only_open: true,
                ..Default::default()
            },
            Config {
                include: "src".into(),
                ..Default::default()
            },
            Config {
                details: true,
                ..Default::default()
            },
        ] {
            assert_eq!(parse(&config.header()).unwrap().0, config);
        }
    }

    #[test]
    fn names_and_malformed_inputs() {
        assert!(is_search(Path::new("query.CODE-SEARCH")));
        assert!(!is_search(Path::new("query.code-search.md")));
        assert_eq!(suggest_name("foo.*bar(baz)"), "foo_bar_baz_.code-search");
        assert_eq!(suggest_name("a-b c_d"), "a-b c_d.code-search");
        assert_eq!(suggest_name(""), "Search.code-search");
        for bad in [
            "",
            "ordinary text",
            "# Flags: RegExp\n\n",
            "# Query: x\n",
            "# Query: x\n# Query: y\n\n",
            "# Query: x\\t\n\n",
            "# Query: x\\\n\n",
            "# Query: x\n# ContextLines: oops\n\n",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn blocks_skip_summary_and_include_context_gaps_and_adjacent_files() {
        let a = "a.txt:\n  2: 猫\n\n  6  tail\n\n";
        let b = "d/b.txt:\n  10: hello\n";
        let text = format!("2 results - 2 files\n\n{a}{b}");
        let first = text.find("a.txt").unwrap();
        let second = text.find("d/b.txt").unwrap();
        let cat = text.find('猫').unwrap();
        assert!(result_blocks(&text, &[0..first, cat + 1..cat + 1]).is_empty());
        assert_eq!(
            result_blocks(&text, &[cat..second, first..first]),
            [first..second]
        );
        assert_eq!(
            result_blocks(&text, &[cat..second + 1]),
            [first..second, second..text.len()]
        );
        assert_eq!(
            result_blocks(&text, &[text.len()..text.len()]),
            [second..text.len()]
        );
    }
}
