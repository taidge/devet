//! Console ranges refer to the original output, without category labels,
//! repeat counts or evaluation prompts added by the renderer.
use super::{Category, ConsoleEntry, Options, Results, Row, source_label};
use crate::dap::ConsoleKind;
use regex::{Regex, RegexBuilder};
use std::ops::Range;

const MAX_HITS: usize = 2000;
const MAX_QUERY_BYTES: usize = 4096;
// The DAP output buffer retains at most 500 entries of 1024 characters.
const MAX_ROWS: usize = 500;
const MAX_ROW_BYTES: usize = 4 * 1024;

fn accepts(category: Category, kind: ConsoleKind) -> bool {
    use ConsoleKind::*;
    match category {
        Category::All => true,
        Category::Stdout => kind == Stdout,
        Category::Stderr => matches!(kind, Stderr | Error),
        Category::Console => matches!(kind, Console | Important),
        Category::Repl => matches!(kind, Input | Result),
    }
}

enum Matcher<'a> {
    Pattern(Regex),
    Fuzzy { query: &'a str, case: bool },
}

fn matcher(query: &str, options: Options) -> Result<Option<Matcher<'_>>, String> {
    if query.is_empty() {
        return Ok(None);
    }
    if query.len() > MAX_QUERY_BYTES {
        return Err(format!("Search is limited to {MAX_QUERY_BYTES} bytes"));
    }
    if options.fuzzy && !options.regex {
        return Ok(Some(Matcher::Fuzzy {
            query,
            case: options.case,
        }));
    }
    let literal;
    let pattern = if options.regex {
        query
    } else {
        literal = regex::escape(query);
        &literal
    };
    RegexBuilder::new(pattern)
        .case_insensitive(!options.case)
        .size_limit(4 * 1024 * 1024)
        .dfa_size_limit(2 * 1024 * 1024)
        .build()
        .map(|pattern| Some(Matcher::Pattern(pattern)))
        .map_err(|error| {
            // Avoid repeating the entire input in the find bar.
            let message = error.to_string();
            let reason = message
                .lines()
                .last()
                .unwrap_or("Invalid search expression");
            reason
                .strip_prefix("error: ")
                .unwrap_or(reason)
                .chars()
                .take(150)
                .collect()
        })
}

// Use the original scalar boundaries throughout: case conversion can change
// byte lengths. Adjacent matched scalars form one painted run.
fn fuzzy(text: &str, query: &str, case: bool) -> Vec<Range<usize>> {
    let mut runs: Vec<Range<usize>> = Vec::new();
    let mut chars = text.char_indices();
    for needle in query.chars() {
        let Some((start, ch)) = chars.find(|&(_, ch)| {
            if case || ch == needle {
                ch == needle
            } else if ch.is_ascii() && needle.is_ascii() {
                ch.eq_ignore_ascii_case(&needle)
            } else {
                ch.to_lowercase().eq(needle.to_lowercase())
            }
        }) else {
            return Vec::new();
        };
        let end = start + ch.len_utf8();
        if let Some(last) = runs.last_mut()
            && last.end == start
        {
            last.end = end;
        } else {
            runs.push(start..end);
        }
    }
    runs
}

impl Matcher<'_> {
    fn collect(
        &self,
        text: &str,
        id: u64,
        offset: usize,
        hits: &mut Vec<(u64, usize)>,
    ) -> Result<Vec<Range<usize>>, String> {
        let mut hit = |start: usize| {
            if hits.len() == MAX_HITS {
                return Err(format!("Over {MAX_HITS} matches. Refine your search."));
            }
            hits.push((id, offset + start));
            Ok(())
        };
        match self {
            Self::Fuzzy { query, case } => {
                let runs = fuzzy(text, query, *case);
                if let Some(first) = runs.first() {
                    hit(first.start)?;
                }
                Ok(runs)
            }
            Self::Pattern(pattern) => {
                let mut runs = Vec::new();
                for found in pattern.find_iter(text) {
                    // Zero-width regex matches have no visible navigation stop.
                    if !found.is_empty() {
                        hit(found.start())?;
                        runs.push(found.range());
                    }
                }
                Ok(runs)
            }
        }
    }
}

pub fn search(entries: &[ConsoleEntry], query: &str, options: Options) -> Result<Results, String> {
    let pattern = matcher(query, options)?;
    if entries.len() > MAX_ROWS {
        return Err(format!("Console search is limited to {MAX_ROWS} rows"));
    }
    let mut results = Results::default();
    for entry in entries.iter().filter(|e| accepts(options.category, e.kind)) {
        if entry.text.len() > MAX_ROW_BYTES {
            return Err("Console entry exceeds the search limit".into());
        }
        let mut row = Row {
            source_label: source_label(entry),
            ..Row::default()
        };
        if let Some(pattern) = &pattern {
            row.highlights = pattern.collect(&entry.text, entry.id, 0, &mut results.hits)?;
            if options.source && !row.source_label.is_empty() {
                row.source_highlights = pattern.collect(
                    &row.source_label,
                    entry.id,
                    entry.text.len() + 1,
                    &mut results.hits,
                )?;
            }
            if options.filter && row.highlights.is_empty() && row.source_highlights.is_empty() {
                continue;
            }
        }
        row.entry = entry.clone();
        results.rows.push(row);
    }
    Ok(results)
}

impl Results {
    /// Keep the same occurrence across output refreshes. Entry IDs increase
    /// monotonically, so even a hit that rolled out of the buffer has a
    /// well-defined insertion point for forward and backward navigation.
    pub fn navigate(&mut self, previous: Option<(u64, usize)>, step: i32) -> Option<(u64, usize)> {
        for row in &mut self.rows {
            row.current = None;
            row.source_current = None;
        }
        if self.hits.is_empty() {
            return None;
        }
        let position = previous.map_or(Err(0), |key| self.hits.binary_search(&key));
        let index = if step == 0 {
            position.unwrap_or(0)
        } else {
            let from = match position {
                Ok(i) => i as i64,
                Err(i) if step > 0 => i as i64 - 1,
                Err(i) => i as i64,
            };
            (from + i64::from(step)).rem_euclid(self.hits.len() as i64) as usize
        };
        let (id, byte) = self.hits[index];
        let row = self.rows.iter_mut().find(|row| row.entry.id == id)?;
        let source_start = row.entry.text.len() + 1;
        let (offset, runs, current) = if byte >= source_start {
            (
                source_start,
                &row.source_highlights,
                &mut row.source_current,
            )
        } else {
            (0, &row.highlights, &mut row.current)
        };
        // A stop covers all runs in this field up to the next stop. For a
        // literal or regex that is one range; a fuzzy stop can span many.
        let limit = self
            .hits
            .get(index + 1)
            .filter(|(next, _)| *next == id)
            .map_or(usize::MAX, |&(_, next)| next);
        let end = runs.partition_point(|r| offset + r.start < limit);
        *current = Some(byte - offset..runs[..end].last()?.end);
        Some((id, byte))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::ConsoleSource;

    fn line(id: u64, kind: ConsoleKind, text: &str) -> ConsoleEntry {
        ConsoleEntry {
            id,
            kind,
            text: text.into(),
            spans: Vec::new(),
            count: 1,
            source: None,
        }
    }

    fn sourced(text: &str, file: &str) -> ConsoleEntry {
        let mut entry = line(11, ConsoleKind::Stdout, text);
        entry.count = 42;
        entry.source = Some(ConsoleSource {
            script: None,
            path: format!("private/{file}").into(),
            line: 88,
            column: 17,
        });
        entry
    }

    #[test]
    fn text_then_source_navigate_in_original_byte_coordinates() {
        let entries = [sourced("🚀aA", "界aA.rs")];
        let options = Options {
            source: true,
            ..Default::default()
        };
        let mut r = search(&entries, "a", options).unwrap();
        assert_eq!(r.hits, [(11, 4), (11, 5), (11, 10), (11, 11)]);
        assert_eq!(r.rows[0].source_label, "界aA.rs");
        assert_eq!(r.rows[0].source_highlights, [3..4, 4..5]);
        assert_eq!(r.rows[0].entry.count, 42);
        let mut previous = None;
        for (step, hit, text, source) in [
            (0, 4, Some(4..5), None),
            (1, 5, Some(5..6), None),
            (1, 10, None, Some(3..4)),
            (0, 10, None, Some(3..4)),
            (1, 11, None, Some(4..5)),
            (1, 4, Some(4..5), None),
            (-1, 11, None, Some(4..5)),
        ] {
            previous = r.navigate(previous, step);
            assert_eq!(previous, Some((11, hit)));
            assert_eq!(r.rows[0].current, text);
            assert_eq!(r.rows[0].source_current, source);
        }
    }

    #[test]
    fn fuzzy_runs_make_one_stop_per_field_and_do_not_join_across_fields() {
        let entries = [sourced("🚀Éa -- 中文", "éA_中文.rs")];
        let mut options = Options {
            fuzzy: true,
            source: true,
            filter: true,
            ..Default::default()
        };
        let mut r = search(&entries, "éa中文", options).unwrap();
        assert_eq!(r.hits, [(11, 4), (11, 18)]);
        assert_eq!(r.rows[0].highlights, [4..7, 11..17]);
        assert_eq!(r.rows[0].source_highlights, [0..3, 4..10]);
        let first = r.navigate(None, 0);
        assert_eq!(r.rows[0].current, Some(4..17));
        assert_eq!(r.navigate(first, 1), Some((11, 18)));
        assert_eq!(r.rows[0].current, None);
        assert_eq!(r.rows[0].source_current, Some(0..10));
        assert!(search(&entries, "🚀rs", options).unwrap().rows.is_empty());
        options.case = true;
        assert!(search(&entries, "éa中文", options).unwrap().rows.is_empty());
        assert_eq!(
            search(&entries, "éA中文", options).unwrap().hits,
            [(11, 18)]
        );
        options.source = false;
        assert!(search(&entries, "éA中文", options).unwrap().rows.is_empty());
    }

    #[test]
    fn only_the_visible_source_file_part_is_searchable_and_regex_wins() {
        let entries = [sourced("log", "part1part2.rs")];
        let initial = search(&entries, "", Options::default()).unwrap();
        assert_eq!(initial.rows[0].source_label, "part1part2.rs");
        assert!(
            search(&entries, "part", Options::default())
                .unwrap()
                .hits
                .is_empty()
        );
        let mut options = Options {
            fuzzy: true,
            regex: true,
            source: true,
            filter: true,
            ..Default::default()
        };
        assert!(
            search(&entries, "private|42|88|17", options)
                .unwrap()
                .rows
                .is_empty()
        );
        let result = search(&entries, r"part\d", options).unwrap();
        assert_eq!(result.hits, [(11, 4), (11, 9)]);
        assert_eq!(result.rows[0].source_highlights, [0..5, 5..10]);
        assert!(search(&entries, "[", options).is_err());
        options.category = Category::Repl;
        assert!(search(&entries, "part", options).unwrap().rows.is_empty());
    }

    #[test]
    fn source_and_text_share_the_same_hit_limit() {
        let entries = [
            line(1, ConsoleKind::Stdout, &"x".repeat(MAX_HITS / 2)),
            sourced(&"x".repeat(MAX_HITS / 2), "x.rs"),
        ];
        let options = Options {
            source: true,
            ..Default::default()
        };
        assert!(search(&entries, "x", options).unwrap_err().contains("2000"));
    }

    #[test]
    fn empty_search_keeps_all_rows_of_the_chosen_category_even_in_filter_mode() {
        use ConsoleKind::*;
        let entries = [Stdout, Stderr, Important, Console, Input, Result, Error]
            .into_iter()
            .enumerate()
            .map(|(i, kind)| line(i as u64 + 1, kind, "abc"))
            .collect::<Vec<_>>();
        let ids = |category| {
            let options = Options {
                category,
                filter: true,
                ..Options::default()
            };
            let results = search(&entries, "", options).unwrap();
            assert!(results.hits.is_empty());
            results.rows.iter().map(|r| r.entry.id).collect::<Vec<_>>()
        };
        assert_eq!(ids(Category::All), [1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(ids(Category::Stdout), [1]);
        assert_eq!(ids(Category::Stderr), [2, 7]);
        assert_eq!(ids(Category::Console), [3, 4]);
        assert_eq!(ids(Category::Repl), [5, 6]);
    }

    #[test]
    fn repeat_counts_and_source_metadata_survive_filtering_without_creating_phantom_hits() {
        let mut entry = line(9, ConsoleKind::Stdout, "🦀a.b A.B axb");
        entry.count = 42;
        entry.source = Some(ConsoleSource {
            script: None,
            path: "src/a.b".into(),
            line: 9,
            column: 7,
        });
        let entries = [entry.clone(), line(10, ConsoleKind::Console, "other")];
        let mut options = Options::default();
        let result = search(&entries, "a.b", options).unwrap();
        assert_eq!(result.rows.len(), 2);
        assert_eq!(result.hits, [(9, 4), (9, 8)]);
        assert_eq!(result.rows[0].highlights, [4..7, 8..11]);
        assert!(result.rows[1].highlights.is_empty());
        options.case = true;
        options.filter = true;
        let result = search(&entries, "a.b", options).unwrap();
        assert_eq!(result.rows.len(), 1);
        assert_eq!(result.rows[0].entry, entry);
        assert_eq!(result.hits, [(9, 4)]);
        options.regex = true;
        assert_eq!(
            search(&entries, "a.b", options).unwrap().hits,
            [(9, 4), (9, 12)]
        );
        assert!(search(&entries, "42|src", options).unwrap().rows.is_empty());
    }

    #[test]
    fn unicode_matches_reference_original_bytes_and_allow_case_sensitive_search() {
        let entries = [line(7, ConsoleKind::Result, "🚀Éé e\u{301}变量")];
        let mut options = Options {
            regex: true,
            ..Options::default()
        };
        let query = r"é|e\p{M}|变量";
        let result = search(&entries, query, options).unwrap();
        assert_eq!(result.rows[0].highlights, [4..6, 6..8, 9..12, 12..18]);
        let spans: Vec<_> = result.rows[0]
            .highlights
            .iter()
            .map(|r| &entries[0].text[r.clone()])
            .collect();
        assert_eq!(spans, ["É", "é", "e\u{301}", "变量"]);
        options.case = true;
        assert_eq!(
            search(&entries, query, options).unwrap().hits,
            [(7, 6), (7, 9), (7, 12)]
        );
    }

    #[test]
    fn empty_regex_matches_are_not_navigation_stops_and_errors_are_distinct() {
        let entries = [line(7, ConsoleKind::Important, "  value")];
        let options = Options {
            regex: true,
            filter: true,
            ..Options::default()
        };
        let mut empty = search(&entries, r"^|\b|$", options).unwrap();
        assert!(empty.rows.is_empty() && empty.hits.is_empty());
        assert_eq!(empty.navigate(Some((7, 2)), 1), None);
        assert_eq!(
            search(&entries, "^|value|$", options).unwrap().hits,
            [(7, 2)]
        );
        let error = search(&entries, "[", options).unwrap_err();
        assert!(!error.is_empty() && !error.contains('\n'));
        assert!(search(&entries, "[", Options::default()).is_ok());
    }

    #[test]
    fn repeated_navigation_has_only_one_current_span_and_wraps_in_both_directions() {
        let entries = [
            line(20, ConsoleKind::Input, "x-x"),
            line(50, ConsoleKind::Result, "x"),
        ];
        let mut results = search(&entries, "x", Options::default()).unwrap();
        let mut previous = None;
        for (step, expected) in [
            (0, (20, 0)),
            (1, (20, 2)),
            (0, (20, 2)),
            (1, (50, 0)),
            (1, (20, 0)),
            (-1, (50, 0)),
            (-1, (20, 2)),
        ] {
            previous = results.navigate(previous, step);
            assert_eq!(previous, Some(expected));
            let current: Vec<_> = results
                .rows
                .iter()
                .filter_map(|row| {
                    let span = row.current.as_ref()?;
                    assert!(row.highlights.contains(span));
                    Some((row.entry.id, span.start))
                })
                .collect();
            assert_eq!(current, [expected]);
        }
        assert_eq!(results.navigate(None, -1), Some((50, 0)));
        assert_eq!(results.navigate(None, 1), Some((20, 0)));
    }

    #[test]
    fn buffer_eviction_and_a_changed_pattern_choose_the_nearest_remaining_hit() {
        let entries = [
            line(20, ConsoleKind::Input, "x-x"),
            line(50, ConsoleKind::Result, "x"),
        ];
        let mut results = search(&entries, "x", Options::default()).unwrap();
        assert_eq!(results.navigate(Some((1, 7)), 0), Some((20, 0)));
        assert_eq!(results.navigate(Some((1, 7)), 1), Some((20, 0)));
        assert_eq!(results.navigate(Some((1, 7)), -1), Some((50, 0)));
        assert_eq!(results.navigate(Some((20, 1)), 1), Some((20, 2)));
        assert_eq!(results.navigate(Some((20, 1)), -1), Some((20, 0)));
        assert_eq!(results.navigate(Some((40, 0)), 1), Some((50, 0)));
        assert_eq!(results.navigate(Some((40, 0)), -1), Some((20, 2)));
        results.hits.clear();
        assert_eq!(results.navigate(Some((20, 2)), 1), None);
        assert!(results.rows.iter().all(|r| r.current.is_none()));
    }

    #[test]
    fn excessive_searches_fail_explicitly_instead_of_returning_a_partial_count() {
        let mut entries = vec![
            line(1, ConsoleKind::Stdout, &"x".repeat(MAX_HITS / 2)),
            line(2, ConsoleKind::Stdout, &"x".repeat(MAX_HITS / 2)),
        ];
        let options = Options::default();
        assert_eq!(search(&entries, "x", options).unwrap().hits.len(), MAX_HITS);
        entries.push(line(3, ConsoleKind::Stdout, "x"));
        assert!(search(&entries, "x", options).unwrap_err().contains("2000"));
        assert!(search(&entries, &"a".repeat(MAX_QUERY_BYTES + 1), options).is_err());
        assert!(search(&entries, "", options).is_ok());
    }
}
