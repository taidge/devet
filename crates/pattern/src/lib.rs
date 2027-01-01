//! A compiled pattern shared by the editor and workspace search. All ranges
//! here are UTF-8 byte ranges in the original, unmodified input.

use regex::{Captures, Regex, RegexBuilder};
use std::{collections::HashMap, ops::Range, sync::LazyLock};

pub const MAX_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Hash)]
pub struct Options {
    pub case: bool,
    pub word: bool,
    pub regex: bool,
}

#[derive(Clone, Debug)]
pub struct Pattern {
    matcher: Regex,
    regex: bool,
}

impl Pattern {
    pub fn new(query: &str, options: Options) -> Result<Self, String> {
        if query.is_empty() {
            return Err("Enter a search term".into());
        }
        if query.len() > MAX_BYTES as usize {
            return Err("Search term exceeds 2 MiB".into());
        }
        let mut source = if options.regex {
            query.to_owned()
        } else {
            regex::escape(query)
        };
        if options.word {
            // Require non-word neighbors. Plain \b would lose matches like
            // "C++" or ".env" whose own outer characters are punctuation.
            source = format!(r"\b{{start-half}}(?:{source})\b{{end-half}}");
        }
        let matcher = RegexBuilder::new(&source)
            .case_insensitive(!options.case)
            .multi_line(true)
            .build()
            .map_err(|err| {
                let message = err.to_string();
                let reason = message.lines().last().unwrap_or("Pattern is too complex");
                format!(
                    "Invalid search pattern: {}",
                    reason.trim_start_matches("error: ")
                )
            })?;
        Ok(Self {
            matcher,
            regex: options.regex,
        })
    }

    pub fn matches<'a>(&'a self, text: &'a str) -> impl Iterator<Item = Range<usize>> + 'a {
        self.matcher.find_iter(text).map(|m| m.range())
    }

    pub fn count(&self, text: &str, limit: usize) -> usize {
        self.matches(text).take(limit).count()
    }

    /// Like TextModelSearch, each disjoint selection is its own search input.
    /// Anchors and greedy captures therefore stop at the selection edges.
    /// Return original byte offsets, counting a shared empty boundary once.
    pub fn matches_in<'a>(
        &'a self,
        text: &'a str,
        ranges: &'a [Range<usize>],
    ) -> impl Iterator<Item = Range<usize>> + 'a {
        let mut empty = None;
        ranges
            .iter()
            .flat_map(move |range| {
                let base = range.start;
                text.get(range.clone()).into_iter().flat_map(move |part| {
                    self.matches(part)
                        .map(move |r| base + r.start..base + r.end)
                })
            })
            .filter(move |r| !r.is_empty() || empty.replace(r.start) != Some(r.start))
    }

    pub fn find_in(
        &self,
        text: &str,
        ranges: &[Range<usize>],
        current: Option<Range<usize>>,
        backward: bool,
        wrap: bool,
    ) -> Option<Range<usize>> {
        let mut edge = None;
        let mut previous = None;
        for hit in self.matches_in(text, ranges) {
            if backward {
                if current
                    .as_ref()
                    .is_none_or(|r| hit.end <= r.start && &hit != r)
                {
                    previous = Some(hit.clone());
                } else if previous.is_some() || !wrap {
                    break;
                }
                edge = Some(hit);
            } else {
                if current
                    .as_ref()
                    .is_none_or(|r| hit.start >= r.end && &hit != r)
                {
                    return Some(hit);
                }
                edge.get_or_insert(hit);
            }
        }
        previous.or_else(|| edge.filter(|_| wrap))
    }

    /// Require an actual enumerated hit, including for an empty selection.
    /// Starting a new regex search at the caret can otherwise manufacture a
    /// match suppressed by the previous non-empty match.
    pub fn replace_one_in(
        &self,
        text: &str,
        ranges: &[Range<usize>],
        selection: Range<usize>,
        replacement: &str,
    ) -> Result<Option<String>, String> {
        text.get(selection.clone()).ok_or("Invalid selection")?;
        for scope in ranges {
            if scope.start > selection.start {
                break;
            }
            if scope.end < selection.end {
                continue;
            }
            let part = text.get(scope.clone()).ok_or("Invalid search range")?;
            let local = selection.start - scope.start..selection.end - scope.start;
            if let Some(captures) = self
                .matcher
                .captures_iter(part)
                .take_while(|c| c.get(0).unwrap().start() <= local.start)
                .find(|c| c.get(0).unwrap().range() == local)
            {
                let limit = (MAX_BYTES as usize)
                    .checked_sub(text.len() - selection.len())
                    .ok_or("Replacement exceeds the editor limit")?;
                let mut output = String::new();
                self.template(replacement)
                    .write(&mut output, Some(&captures), limit)?;
                return Ok(Some(output));
            }
        }
        Ok(None)
    }

    /// Wrap at either edge. An empty match at the current caret must not
    /// prevent movement to the next match, including after a multibyte scalar.
    pub fn find(
        &self,
        text: &str,
        selection: Range<usize>,
        backward: bool,
    ) -> Option<Range<usize>> {
        text.get(selection.clone())?;
        if backward {
            let mut previous = None;
            let mut last = None;
            for hit in self.matches(text) {
                if hit.end <= selection.start && hit.start < selection.start {
                    previous = Some(hit.clone());
                } else if previous.is_some() {
                    break;
                }
                last = Some(hit);
            }
            return previous.or(last);
        }
        // Searching the original text with a start index preserves anchors
        // and word boundaries at the cursor.
        if let Some(hit) = self.matcher.find_at(text, selection.end) {
            if hit.end() > selection.end {
                return Some(hit.range());
            }
            if let Some(ch) = text[selection.end..].chars().next()
                && let Some(next) = self.matcher.find_at(text, selection.end + ch.len_utf8())
            {
                return Some(next.range());
            }
        }
        self.matcher.find(text).map(|m| m.range())
    }

    /// Return only the replacement, preserving the context around the selection.
    pub fn replace_one(
        &self,
        text: &str,
        selection: Range<usize>,
        replacement: &str,
    ) -> Option<String> {
        text.get(selection.clone())?;
        let captures = self.matcher.captures_at(text, selection.start)?;
        if captures.get(0)?.range() != selection {
            return None;
        }
        let limit = (MAX_BYTES as usize).checked_sub(text.len() - selection.len())?;
        let mut output = String::new();
        self.template(replacement)
            .write(&mut output, Some(&captures), limit)
            .ok()?;
        Some(output)
    }

    /// Stream matches into a byte-limited result. Check even individual
    /// capture substitutions before appending, since "$1$1..." can amplify a
    /// single large match far beyond the document limit.
    pub fn replace_all(
        &self,
        text: &str,
        replacement: &str,
        limit: usize,
    ) -> Result<(String, usize), String> {
        self.replace_recording(text, replacement, limit, |_, _| {})
    }

    /// Report exact source and output ranges while expanding captures. This
    /// also tracks deletions and zero-width matches, which cannot be recovered
    /// by searching the resulting text. Ordinary editor replacements need no
    /// additional allocations for the trace.
    pub fn replace_recording(
        &self,
        text: &str,
        replacement: &str,
        limit: usize,
        record: impl FnMut(Range<usize>, Range<usize>),
    ) -> Result<(String, usize), String> {
        self.replace_ranges(text, &[0..text.len()], replacement, limit, record, |_| {})
    }

    /// Replace in one pass and return the rebased selection boundaries. This
    /// stores one range per selection, even for millions of empty matches.
    pub fn replace_all_in(
        &self,
        text: &str,
        ranges: &[Range<usize>],
        replacement: &str,
        limit: usize,
    ) -> Result<(String, usize, Vec<Range<usize>>), String> {
        let mut mapped = Vec::with_capacity(ranges.len());
        let (text, count) = self.replace_ranges(
            text,
            ranges,
            replacement,
            limit,
            |_, _| {},
            |r| mapped.push(r),
        )?;
        Ok((text, count, mapped))
    }

    fn replace_ranges(
        &self,
        text: &str,
        ranges: &[Range<usize>],
        replacement: &str,
        limit: usize,
        mut record: impl FnMut(Range<usize>, Range<usize>),
        mut rebase: impl FnMut(Range<usize>),
    ) -> Result<(String, usize), String> {
        let template = self.template(replacement);
        let groups = template.0.iter().any(|p| matches!(p, Part::Group(_)));
        let mut output = String::with_capacity(text.len().min(limit));
        let mut end = 0;
        let mut count = 0;
        let mut empty = None;
        for scope in ranges {
            let part = text.get(scope.clone()).ok_or("Invalid search range")?;
            append(
                &mut output,
                text.get(end..scope.start)
                    .ok_or("Overlapping search ranges")?,
                limit,
            )?;
            end = scope.start;
            let first = output.len();
            let mut emit =
                |local: Range<usize>, captures: Option<&Captures<'_>>| -> Result<(), String> {
                    let range = local.start + scope.start..local.end + scope.start;
                    if range.is_empty() && empty.replace(range.start) == Some(range.start) {
                        return Ok(());
                    }
                    append(&mut output, &text[end..range.start], limit)?;
                    let start = output.len();
                    template.write(&mut output, captures, limit)?;
                    end = range.end;
                    record(range, start..output.len());
                    count += 1;
                    Ok(())
                };
            if groups {
                for captures in self.matcher.captures_iter(part) {
                    emit(captures.get(0).unwrap().range(), Some(&captures))?;
                }
            } else {
                for range in self.matches(part) {
                    emit(range, None)?;
                }
            }
            append(&mut output, &text[end..scope.end], limit)?;
            end = scope.end;
            rebase(first..output.len());
        }
        append(&mut output, &text[end..], limit)?;
        Ok((output, count))
    }

    fn template<'a>(&self, replacement: &'a str) -> Template<'a> {
        if !self.regex || !replacement.contains(['$', '\\']) {
            return Template(vec![Part::Literal(replacement)]);
        }
        // Parse once per replacement operation, not once per match.
        static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\$(?:\$|&|\{[^}]*\}|[0-9]+|[A-Za-z_][0-9A-Za-z_]*)|\\[nt\\]").unwrap()
        });
        let names: HashMap<_, _> = self
            .matcher
            .capture_names()
            .enumerate()
            .filter_map(|(i, name)| Some((name?, i)))
            .collect();
        let mut parts = Vec::new();
        let mut end = 0;
        for found in TOKEN.find_iter(replacement) {
            if end < found.start() {
                parts.push(Part::Literal(&replacement[end..found.start()]));
            }
            end = found.end();
            let part = match found.as_str() {
                "$$" => Part::Literal("$"),
                "$&" => Part::Group(0),
                r"\n" => Part::Literal("\n"),
                r"\t" => Part::Literal("\t"),
                r"\\" => Part::Literal("\\"),
                token => {
                    let key = if token.starts_with("${") {
                        &token[2..token.len() - 1]
                    } else {
                        &token[1..]
                    };
                    let id = key
                        .parse::<usize>()
                        .ok()
                        .or_else(|| names.get(key).copied());
                    let Some(id) = id.filter(|&id| id < self.matcher.captures_len()) else {
                        continue;
                    };
                    Part::Group(id)
                }
            };
            parts.push(part);
        }
        if end < replacement.len() {
            parts.push(Part::Literal(&replacement[end..]));
        }
        Template(parts)
    }
}

enum Part<'a> {
    Literal(&'a str),
    Group(usize),
}

struct Template<'a>(Vec<Part<'a>>);

impl Template<'_> {
    fn write(
        &self,
        output: &mut String,
        captures: Option<&Captures<'_>>,
        limit: usize,
    ) -> Result<(), String> {
        for part in &self.0 {
            match part {
                Part::Literal(s) => append(output, s, limit)?,
                Part::Group(i) => {
                    if let Some(group) = captures.and_then(|caps| caps.get(*i)) {
                        append(output, group.as_str(), limit)?;
                    }
                }
            }
        }
        Ok(())
    }
}

pub fn append(output: &mut String, part: &str, limit: usize) -> Result<(), String> {
    if part.len() > limit.saturating_sub(output.len()) {
        return Err(format!("Replacement would exceed {limit} bytes"));
    }
    output.push_str(part);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regex(query: &str) -> Pattern {
        Pattern::new(
            query,
            Options {
                regex: true,
                ..Options::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn adjacent_ranges_share_zero_width_boundaries_but_not_greedy_matches() {
        let text = "猫🦀a";
        let scopes = [0..3, 3..7];
        let empty = regex("(?:)");
        assert_eq!(
            empty.matches_in(text, &scopes).collect::<Vec<_>>(),
            [0..0, 3..3, 7..7]
        );
        assert_eq!(empty.find_in(text, &scopes, None, true, false), Some(7..7));
        assert_eq!(empty.find_in(text, &scopes, Some(7..7), false, false), None);
        assert_eq!(
            empty.find_in(text, &scopes, Some(7..7), false, true),
            Some(0..0)
        );
        assert_eq!(
            empty.find_in(text, &scopes, Some(0..0), true, true),
            Some(7..7)
        );
        assert_eq!(
            empty.replace_all_in(text, &scopes, "|", 11).unwrap(),
            ("|猫|🦀|a".into(), 3, vec![0..5, 5..10])
        );
        let greedy = regex("^(.+)$");
        assert_eq!(
            greedy.replace_all_in(text, &scopes, "<$1>", 12).unwrap(),
            ("<猫><🦀>a".into(), 2, vec![0..5, 5..11])
        );
        assert_eq!(
            greedy
                .replace_one_in(text, &scopes, 3..7, "[$1]")
                .unwrap()
                .as_deref(),
            Some("[🦀]")
        );
        assert_eq!(
            greedy.replace_one_in(text, &scopes, 0..7, "x").unwrap(),
            None
        );
        assert_eq!(
            greedy.replace_one_in(text, &scopes, 7..8, "x").unwrap(),
            None
        );
        assert!(greedy.replace_all_in(text, &scopes, "<$1>", 11).is_err());
        assert!(greedy.replace_all_in(text, &[0..7, 3..8], "", 100).is_err());
        assert!(greedy.replace_all_in(text, &[0..1], "", 100).is_err());
        assert!(empty.replace_one_in(text, &scopes, 2..2, "").is_err());
    }

    #[test]
    fn literal_navigation_wraps_in_both_directions_using_utf8_offsets() {
        let p = Pattern::new("a.b", Options::default()).unwrap();
        let text = "🦀A.b axb a.B";
        assert_eq!(p.count(text, 20), 2);
        assert_eq!(p.count(text, 1), 1);
        assert_eq!(p.count(text, 0), 0);
        assert_eq!(p.find(text, 0..0, false), Some(4..7));
        assert_eq!(p.find(text, 4..7, false), Some(12..15));
        assert_eq!(p.find(text, 12..15, false), Some(4..7));
        assert_eq!(p.find(text, 4..7, true), Some(12..15));
        assert_eq!(p.find(text, 12..15, true), Some(4..7));
        assert_eq!(p.find(text, 2..2, false), None);
        assert_eq!(p.find(text, 0..100, true), None);
    }

    #[test]
    fn whole_words_honor_unicode_and_punctuation_without_changing_capture_numbers() {
        let opts = Options {
            word: true,
            case: true,
            regex: false,
        };
        let p = Pattern::new("cat", opts).unwrap();
        assert_eq!(
            p.count("cat Cat cat2 bobcat 🐈cat _cat αcat cat界 cat\u{301}", 100),
            2
        );
        assert_eq!(p.find("bobcat cat", 3..3, false), Some(7..10));
        assert!(p.replace_one("bobcat", 3..6, "dog").is_none());
        assert_eq!(
            Pattern::new("C++", opts)
                .unwrap()
                .count("C++ C++17 xC++", 10),
            1
        );
        let p = Pattern::new(
            "(cat|dog)",
            Options {
                regex: true,
                ..opts
            },
        )
        .unwrap();
        assert_eq!(
            p.replace_all("dog cats cat", "<$1>", 100).unwrap(),
            ("<dog> cats <cat>".into(), 2)
        );
    }

    #[test]
    fn zero_width_search_advances_between_unicode_scalars_and_lines() {
        let text = "猫\n🦀\n";
        let p = regex("^");
        assert_eq!(p.find(text, 0..0, false), Some(4..4));
        assert_eq!(p.find(text, 4..4, false), Some(9..9));
        assert_eq!(p.find(text, 9..9, false), Some(0..0));
        assert_eq!(p.find(text, 0..0, true), Some(9..9));
        assert_eq!(p.find(text, 4..4, true), Some(0..0));
        assert_eq!(
            p.replace_all(text, ">", 100).unwrap(),
            (">猫\n>🦀\n>".into(), 3)
        );
        let p = regex("(?:)");
        assert_eq!(
            p.replace_all("猫🦀", "-", 10).unwrap(),
            ("-猫-🦀-".into(), 3)
        );
        assert_eq!(p.find("猫🦀", 0..0, false), Some(3..3));
        assert_eq!(p.find("猫🦀", 3..3, true), Some(0..0));
        // A nonempty match also suppresses an immediately adjacent empty
        // match at its end, as it does in count and replace_all.
        let p = regex("a*");
        assert_eq!(p.count("aa", 10), 1);
        assert_eq!(p.find("aa", 0..2, false), Some(0..2));
    }

    #[test]
    fn replacements_expand_only_in_regex_mode_and_only_for_the_exact_selection() {
        let literal = Pattern::new("a.b", Options::default()).unwrap();
        assert_eq!(
            literal.replace_all("a.b", r"$1$$\n", 20).unwrap(),
            (r"$1$$\n".into(), 1)
        );
        let p = regex(r"(?P<label>\p{L}+):(\d+)");
        let text = "猫:42 dog:1";
        assert_eq!(
            p.replace_one(text, 0..6, r"$2\t${label} $$").as_deref(),
            Some("42\t猫 $")
        );
        assert!(p.replace_one(text, 0..5, "x").is_none());
        assert!(p.replace_one(text, 1..6, "x").is_none());
        assert_eq!(
            p.replace_all(text, r"$2 $1", 100).unwrap(),
            ("42 猫 1 dog".into(), 2)
        );
        assert_eq!(
            p.replace_all("none", "ignored", 4).unwrap(),
            ("none".into(), 0)
        );
        assert!(regex("^cat").replace_one("acat", 1..4, "abc").is_none());
    }

    #[test]
    fn trace_records_the_actual_expanded_bytes_and_empty_edits() {
        let pattern = regex(r"(?P<name>猫):(\d+)|^|x+");
        let text = "猫:42\n🐈xx\n";
        let mut edits = vec![];
        let replacement = r"$2${name}";
        let (result, count) = pattern
            .replace_recording(text, replacement, 20, |a, b| edits.push((a, b)))
            .unwrap();
        assert_eq!(result, "42猫\n🐈\n");
        assert_eq!(count, 4);
        assert_eq!(
            edits,
            [
                (0..6, 0..5),
                (7..7, 6..6),
                (11..13, 10..10),
                (14..14, 11..11)
            ]
        );
        assert_eq!(
            pattern.replace_all(text, replacement, 20).unwrap(),
            (result, count)
        );
        let mut emitted = 0;
        assert!(
            pattern
                .replace_recording(text, replacement, 4, |_, _| emitted += 1)
                .is_err()
        );
        assert_eq!(emitted, 0);
    }

    #[test]
    fn invalid_queries_and_large_capture_expansions_fail_without_building_the_result() {
        assert!(Pattern::new("", Options::default()).is_err());
        assert!(
            Pattern::new(
                "[",
                Options {
                    regex: true,
                    ..Options::default()
                }
            )
            .is_err()
        );
        let text = "a".repeat(64 * 1024);
        let p = regex("(a+)");
        let large = "$1".repeat(10_000);
        assert!(p.replace_all(&text, &large, MAX_BYTES as usize).is_err());
        assert!(p.replace_one(&text, 0..text.len(), &large).is_none());
        assert!(p.replace_all("a🦀", "猫", 6).is_err());
        assert!(p.replace_all("unchanged", "", 3).is_err());
        assert_eq!(p.replace_all("aaa", "", 0).unwrap(), (String::new(), 1));
    }
}
