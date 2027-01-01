//! Problems panel model independent of the renderer and language server.
use crate::language::Location;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use regex::Regex;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub at: Location,
    /// One-based UTF-16 end position, matching the language service.
    pub end: (usize, usize),
    pub severity: u8,
    pub source: String,
    pub code: String,
    pub message: String,
    pub related: Vec<(Location, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    /// Comma-separated text or path glob alternatives. "!" excludes a
    /// match. @source:name and !@source:"source name" constrain the result.
    pub query: String,
    pub errors: bool,
    pub warnings: bool,
    pub info: bool,
    pub active_file: bool,
    pub by_position: bool,
    pub table: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    Group(PathBuf, usize),
    Marker(usize),
    Related(usize, usize),
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            query: String::new(),
            errors: true,
            warnings: true,
            info: true,
            active_file: false,
            by_position: false,
            table: false,
        }
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub rows: Vec<Row>,
    /// Indices into the original issue slice, including collapsed children.
    pub matched: Vec<usize>,
}

#[derive(Default)]
struct Terms {
    text: Vec<String>,
    paths: Option<GlobSet>,
    sources: HashSet<String>,
}

impl Terms {
    fn path(&self, path: &str) -> bool {
        self.paths.as_ref().is_some_and(|set| set.is_match(path))
            || self.text.iter().any(|part| path.contains(part))
    }

    fn text(&self, value: &str) -> bool {
        if self.text.is_empty() || value.is_empty() {
            return false;
        }
        let value = value.to_lowercase();
        self.text.iter().any(|part| value.contains(part))
    }
}

#[derive(Default)]
struct Query {
    include: Terms,
    exclude: Terms,
}

// Commas separate alternatives unless they belong to a glob set, a character
// class or a quoted phrase. Keep incomplete expressions usable while typing.
fn parts(query: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0usize;
    let mut quoted = false;
    query.split(move |ch| {
        match ch {
            '"' => quoted = !quoted,
            '{' | '[' if !quoted => depth += 1,
            '}' | ']' if !quoted => depth = depth.saturating_sub(1),
            ',' if !quoted && depth == 0 => return true,
            _ => {}
        }
        false
    })
}

fn path_glob(pattern: &str, set: &mut GlobSetBuilder) -> bool {
    let explicit = pattern
        .strip_prefix("path:")
        .or_else(|| pattern.strip_prefix("file:"));
    let pattern = explicit.unwrap_or(pattern).trim();
    let rooted = pattern.starts_with("./") || pattern.starts_with('/');
    let extension = pattern.starts_with('.') && !pattern.contains('/');
    if !extension && !rooted && explicit.is_none() && !pattern.contains(['*', '?', '[', '{']) {
        return false;
    }
    let pattern = pattern
        .strip_prefix("./")
        .unwrap_or(pattern)
        .trim_matches('/');
    if pattern.is_empty() {
        return false;
    }
    let prefix = if rooted || pattern.starts_with("**/") {
        ""
    } else {
        "**/"
    };
    let star = if extension { "*" } else { "" };
    let file = format!("{prefix}{star}{pattern}");
    let glob = |value: &str| {
        GlobBuilder::new(value)
            .literal_separator(true)
            .backslash_escape(false)
            .build()
    };
    let Ok(exact) = glob(&file) else {
        return false;
    };
    set.add(exact);
    // A pattern may name a directory. Its descendants match as well.
    if !file.ends_with("/**")
        && let Ok(contents) = glob(&format!("{file}/**"))
    {
        set.add(contents);
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FileMatch {
    Hidden,
    All,
    Search,
}

fn display_path(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
        .to_lowercase()
}

impl Query {
    fn parse(text: &str) -> Self {
        static SOURCE: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r#"(?:^|[\s,])(!?)@?source:(?:"([^"]+)"|([^\s,"]+))"#).unwrap()
        });
        let mut query = Self::default();
        if text.trim().is_empty() {
            return query;
        }
        let text = text.to_lowercase();
        let remaining = SOURCE.replace_all(&text, |captures: &regex::Captures<'_>| {
            let terms = if &captures[1] == "!" {
                &mut query.exclude
            } else {
                &mut query.include
            };
            let name = captures.get(2).or_else(|| captures.get(3)).unwrap();
            terms.sources.insert(name.as_str().to_owned());
            if captures[0].starts_with(',') {
                ","
            } else {
                ""
            }
        });
        let mut yes = GlobSetBuilder::new();
        let mut no = GlobSetBuilder::new();
        for part in parts(&remaining) {
            let part = part.trim();
            let (terms, set, part) = if let Some(part) = part.strip_prefix('!') {
                (&mut query.exclude, &mut no, part.trim())
            } else {
                (&mut query.include, &mut yes, part)
            };
            if part.is_empty() {
                continue;
            }
            let literal = part.strip_prefix('"').and_then(|s| s.strip_suffix('"'));
            let value = literal.unwrap_or(part).replace('\\', "/");
            if !value.is_empty() && (literal.is_some() || !path_glob(&value, set)) {
                terms.text.push(value);
            }
        }
        query.include.paths = yes.build().ok().filter(|set| !set.is_empty());
        query.exclude.paths = no.build().ok().filter(|set| !set.is_empty());
        query
    }

    fn source(&self, source: &str) -> bool {
        if self.include.sources.is_empty() && self.exclude.sources.is_empty() {
            return true;
        }
        let source = source.to_lowercase();
        !self.exclude.sources.contains(&source)
            && (self.include.sources.is_empty() || self.include.sources.contains(&source))
    }

    fn file(&self, path: &Path, root: &Path) -> FileMatch {
        let all = self.include.text.is_empty() && self.include.paths.is_none();
        if all && self.exclude.text.is_empty() && self.exclude.paths.is_none() {
            return FileMatch::All;
        }
        let path = display_path(path, root);
        if self.exclude.path(&path) {
            FileMatch::Hidden
        } else if all || self.include.path(&path) {
            FileMatch::All
        } else if self.include.text.is_empty() {
            FileMatch::Hidden
        } else {
            FileMatch::Search
        }
    }

    // A related message can make its parent visible. In that case the
    // expanded tree shows the matching children, not unrelated siblings.
    fn related(&self, root: &Path, location: &Location, message: &str, all: bool) -> bool {
        if all && self.exclude.text.is_empty() && self.exclude.paths.is_none() {
            return true;
        }
        let path = display_path(&location.path, root);
        !self.exclude.path(&path)
            && !self.exclude.text(message)
            && (all
                || self.include.text(message)
                || self.include.text.iter().any(|p| path.contains(p)))
    }
}

struct File<'a> {
    path: &'a Path,
    visibility: FileMatch,
    count: usize,
    worst: u8,
    rank: usize,
}

struct Match {
    file: usize,
    index: usize,
    all_related: bool,
}

pub fn build(
    issues: &[Issue],
    root: &Path,
    active: Option<&Path>,
    filter: &Filter,
    collapsed: &HashSet<PathBuf>,
    expanded: &HashSet<usize>,
) -> View {
    if issues.is_empty()
        || (filter.active_file && active.is_none())
        || !(filter.errors || filter.warnings || filter.info)
    {
        return View::default();
    }
    let query = Query::parse(&filter.query);
    let mut files = Vec::new();
    let mut slots = HashMap::new();
    let mut matches = Vec::new();
    for (index, issue) in issues.iter().enumerate() {
        let path = issue.at.path.as_path();
        let enabled = match issue.severity {
            1 => filter.errors,
            2 => filter.warnings,
            _ => filter.info,
        };
        if !enabled || filter.active_file && Some(path) != active || !query.source(&issue.source) {
            continue;
        }
        let file = *slots.entry(path).or_insert_with(|| {
            files.push(File {
                path,
                visibility: query.file(path, root),
                count: 0,
                worst: u8::MAX,
                rank: 0,
            });
            files.len() - 1
        });
        let group = &mut files[file];
        if group.visibility == FileMatch::Hidden
            || query.exclude.text(&issue.source)
            || query.exclude.text(&issue.code)
            || query.exclude.text(&issue.message)
        {
            continue;
        }
        let all_related = group.visibility == FileMatch::All
            || query.include.text(&issue.source)
            || query.include.text(&issue.code)
            || query.include.text(&issue.message);
        if !all_related
            && !issue
                .related
                .iter()
                .any(|(at, msg)| query.related(root, at, msg, false))
        {
            continue;
        }
        group.count += 1;
        group.worst = group.worst.min(issue.severity);
        matches.push(Match {
            file,
            index,
            all_related,
        });
    }
    // Match paths once per file, then rank files once. Sorting many markers
    // on the same path only compares integers and never clones diagnostics.
    let mut order: Vec<_> = (0..files.len()).collect();
    order.sort_unstable_by_key(|&i| files[i].path);
    for (rank, index) in order.into_iter().enumerate() {
        files[index].rank = rank;
    }
    matches.sort_unstable_by_key(|m| {
        let group = &files[m.file];
        let issue = &issues[m.index];
        let priority = if filter.by_position {
            0
        } else if filter.table {
            issue.severity
        } else {
            group.worst
        };
        let severity = if filter.by_position {
            0
        } else {
            issue.severity
        };
        (
            priority,
            group.rank,
            severity,
            issue.at.line,
            issue.at.column,
            issue.severity,
            m.index,
        )
    });
    let capacity = if filter.table || collapsed.is_empty() {
        matches.len()
    } else {
        files
            .iter()
            .filter(|group| group.count != 0)
            .map(|group| {
                if collapsed.contains(group.path) {
                    1
                } else {
                    group.count + 1
                }
            })
            .sum()
    };
    let mut view = View {
        rows: Vec::with_capacity(capacity),
        matched: Vec::with_capacity(matches.len()),
    };
    let mut last = None;
    let mut folded = false;
    for m in matches {
        view.matched.push(m.index);
        if !filter.table && last != Some(m.file) {
            let group = &files[m.file];
            last = Some(m.file);
            folded = collapsed.contains(group.path);
            view.rows
                .push(Row::Group(group.path.to_owned(), group.count));
        }
        if folded {
            continue;
        }
        view.rows.push(Row::Marker(m.index));
        if expanded.contains(&m.index) {
            for (related, (at, message)) in issues[m.index].related.iter().enumerate() {
                if query.related(root, at, message, m.all_related) {
                    view.rows.push(Row::Related(m.index, related));
                }
            }
        }
    }
    view
}

fn position(at: &Location) -> (&Path, usize, usize) {
    (&at.path, at.line, at.column)
}

/// Navigate in source order independent of presentation, skipping every
/// marker at the current position. Wrap once if there is no strict successor.
pub fn next(
    issues: &[Issue],
    matched: &[usize],
    current: Option<&Location>,
    backwards: bool,
) -> Option<usize> {
    let current = current.map(position);
    let candidates = matched.iter().filter_map(|&i| {
        let issue = issues.get(i)?;
        Some((position(&issue.at), issue.severity, i))
    });
    if backwards {
        candidates.min_by_key(|&(at, severity, i)| {
            (
                current.is_some_and(|here| at >= here),
                Reverse(at),
                severity,
                i,
            )
        })
    } else {
        candidates.min_by_key(|&(at, severity, i)| {
            (current.is_some_and(|here| at <= here), at, severity, i)
        })
    }
    .map(|(_, _, index)| index)
}

pub fn step(len: usize, selected: usize, delta: isize) -> usize {
    let last = len.saturating_sub(1);
    selected.min(last).saturating_add_signed(delta).min(last)
}

#[cfg(test)]
mod tests {
    use super::*;
    use Row::{Group, Marker, Related};

    fn file(name: &str) -> PathBuf {
        Path::new("project").join(name)
    }

    fn at(name: &str, line: usize) -> Location {
        Location {
            path: file(name),
            line,
            column: 1,
        }
    }

    fn sample() -> Vec<Issue> {
        let mut issues: Vec<_> = [
            ("b.rs", 1, 2, "lint", "unused variable"),
            ("b.rs", 8, 1, "rustc", "type mismatch"),
            ("a.rs", 3, 2, "lint", "deprecated"),
            ("src/c.ts", 4, 1, "TypeScript Compiler", "missing value"),
            ("b.rs", 2, 1, "rustc", "missing field"),
            ("target/temp.rs", 4, 4, "lint-extra", "generated"),
            ("b.rs", 9, 3, "rustc", "说明 信息"),
        ]
        .into_iter()
        .map(|(name, line, severity, source, message)| Issue {
            at: at(name, line),
            end: (line, 2),
            severity,
            source: source.into(),
            code: String::new(),
            message: message.into(),
            related: vec![],
        })
        .collect();
        issues[1].related = vec![
            (at("detail.rs", 4), "expected tuple".into()),
            (at("src/defs.rs", 2), "declared here".into()),
        ];
        issues
    }

    fn query(text: &str) -> View {
        let filter = Filter {
            query: text.into(),
            ..Filter::default()
        };
        build(
            &sample(),
            Path::new("project"),
            None,
            &filter,
            &HashSet::new(),
            &HashSet::from([1]),
        )
    }

    #[test]
    fn grouping_uses_the_worst_remaining_severity_and_preserves_folded_results() {
        let issues = sample();
        let mut filter = Filter::default();
        let folded = HashSet::from([file("b.rs")]);
        let view = |f: &Filter| {
            build(
                &issues,
                Path::new("project"),
                None,
                f,
                &folded,
                &HashSet::from([1]),
            )
        };
        assert_eq!(view(&filter).matched, [4, 1, 0, 6, 3, 2, 5]);
        assert_eq!(
            view(&filter).rows,
            [
                Group(file("b.rs"), 4),
                Group(file("src/c.ts"), 1),
                Marker(3),
                Group(file("a.rs"), 1),
                Marker(2),
                Group(file("target/temp.rs"), 1),
                Marker(5)
            ]
        );
        filter.errors = false;
        assert_eq!(view(&filter).matched, [2, 0, 6, 5]);
        filter.warnings = false;
        assert_eq!(view(&filter).matched, [6, 5]);
        filter.info = false;
        assert_eq!(view(&filter), View::default());
    }

    #[test]
    fn flat_table_ignores_collapsed_files_and_position_order_is_global() {
        let issues = sample();
        let mut filter = Filter {
            table: true,
            ..Filter::default()
        };
        let view = |f: &Filter| {
            build(
                &issues,
                Path::new("project"),
                None,
                f,
                &HashSet::from([file("b.rs")]),
                &HashSet::from([1]),
            )
        };
        assert_eq!(
            view(&filter).rows,
            [
                Marker(4),
                Marker(1),
                Related(1, 0),
                Related(1, 1),
                Marker(3),
                Marker(2),
                Marker(0),
                Marker(6),
                Marker(5)
            ]
        );
        filter.by_position = true;
        assert_eq!(view(&filter).matched, [2, 0, 4, 1, 6, 3, 5]);
        filter.table = false;
        assert_eq!(view(&filter).matched, [2, 0, 4, 1, 6, 3, 5]);
    }

    #[test]
    fn filters_sources_phrases_and_exclusions_case_insensitively() {
        assert_eq!(query("@SOURCE:lint").matched, [2, 0]);
        assert_eq!(
            query(r#"@source:"typescript compiler" @source:rustc missing"#).matched,
            [4, 3]
        );
        assert_eq!(query("missing !@source:rustc").matched, [3]);
        assert_eq!(query("type source:RustC mismatch").matched, [1]);
        assert!(query("@source:rustc !@source:rustc").matched.is_empty());
        assert_eq!(query("!missing").matched, [1, 0, 6, 2, 5]);
        assert_eq!(query("说明").matched, [6]);
        assert_eq!(query("LINT-EXTRA").matched, [5]);
    }

    #[test]
    fn glob_sets_exclude_folders_and_accept_windows_separators() {
        assert_eq!(query(".rs, !**/target/**").matched, [4, 1, 0, 6, 2]);
        assert_eq!(query(r"*.{ts,rs}, !target, !b.rs").matched, [3, 2]);
        assert_eq!(query(r"src\*.ts").matched, [3]);
        assert_eq!(query("SRC/c").matched, [3]);
        assert_eq!(query("path:target").matched, [5]);
        assert_eq!(query("!.rs").matched, [3]);
        assert_eq!(query("*.rs, !generated, !unused").matched, [4, 1, 6, 2]);
        assert!(query("[unfinished").matched.is_empty());
    }

    #[test]
    fn matching_related_text_keeps_parent_and_the_original_related_index() {
        let expected = [Group(file("b.rs"), 1), Marker(1), Related(1, 1)];
        assert_eq!(query("declared").rows, expected);
        assert_eq!(query("defs.rs").rows, expected);
        let filter = Filter {
            active_file: true,
            query: "declared".into(),
            ..Filter::default()
        };
        let view = |active: Option<&Path>| {
            build(
                &sample(),
                Path::new("project"),
                active,
                &filter,
                &HashSet::new(),
                &HashSet::new(),
            )
        };
        assert_eq!(view(Some(&file("b.rs"))).matched, [1]);
        assert!(view(Some(&file("src/defs.rs"))).matched.is_empty());
        assert!(view(None).matched.is_empty());
    }

    #[test]
    fn source_navigation_wraps_between_files_and_skips_duplicates_at_the_caret() {
        let mut issues = sample();
        let mut duplicate = issues[0].clone();
        duplicate.severity = 1;
        issues.push(duplicate);
        let matched = [usize::MAX, 1, 2, 7, 0, 4];
        let pick = |loc: Option<&Location>, back| next(&issues, &matched, loc, back);
        assert_eq!(pick(None, false), Some(2));
        assert_eq!(pick(None, true), Some(1));
        assert_eq!(pick(Some(&issues[2].at), false), Some(7));
        assert_eq!(pick(Some(&issues[7].at), false), Some(4));
        assert_eq!(pick(Some(&issues[0].at), true), Some(2));
        assert_eq!(pick(Some(&issues[1].at), false), Some(2));
        assert_eq!(pick(Some(&issues[2].at), true), Some(1));
        assert_eq!(pick(Some(&at("b.rs", 5)), true), Some(4));
        assert_eq!(next(&issues, &[1], Some(&issues[1].at), true), Some(1));
        assert_eq!(next(&issues, &[], None, false), None);
    }

    #[test]
    fn list_motion_clamps_after_filtering_and_never_overflows() {
        assert_eq!(step(0, 99, 1), 0);
        assert_eq!(step(3, 9, -1), 1);
        assert_eq!(step(5, 3, isize::MIN), 0);
        assert_eq!(step(5, 1, isize::MAX), 4);
        assert_eq!(step(5, 0, -1), 0);
    }
}
