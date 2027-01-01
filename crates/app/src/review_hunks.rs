//! Unified diff navigation for read-only refactor tabs.
use std::ops::Range;

#[derive(Clone, Debug, Default)]
pub(super) struct Hunks {
    // Byte ranges into the immutable tab body, excluding the common preface
    // and the --- / +++ file header. Zero selects the complete comparison.
    blocks: Vec<Range<usize>>,
    current: usize,
}

fn extent(field: &str) -> Option<(usize, usize)> {
    let parse = |s: &str| {
        if !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse::<usize>().ok()
    };
    let (start, count) = field.split_once(',').unwrap_or((field, "1"));
    let start = parse(start)?;
    let count = parse(count)?;
    // A zero-length span is numbered by the *preceding* line, including
    // -0,0 for an insertion at the beginning of an empty file.
    let first = start.checked_add(usize::from(count == 0))?;
    first.checked_add(count)?;
    (first != 0).then_some((first, count))
}

fn header(row: &str) -> Option<(usize, usize, usize)> {
    let fields = row.strip_prefix("@@ -")?.strip_suffix(" @@")?;
    let (left, right) = fields.split_once(" +")?;
    let (first, old) = extent(left)?;
    let (_, new) = extent(right)?;
    (old != 0 || new != 0).then_some((first, old, new))
}

impl Hunks {
    pub(super) fn new(body: &str, line: Option<usize>) -> Self {
        // Both producers emit one file per tab. Titles, paths and notes may
        // themselves resemble hunk headers, so require the file header pair.
        let offsets = std::iter::once(0).chain(body.match_indices('\n').map(|(i, _)| i + 1));
        let rows: Vec<_> = offsets.zip(body.lines()).collect();
        let Some(pair) = rows.windows(3).position(|w| {
            w[0].1.starts_with("--- ") && w[1].1.starts_with("+++ ") && header(w[2].1).is_some()
        }) else {
            return Self::default();
        };
        let mut view = Self::default();
        let mut i = pair + 2;
        while let Some(&(start, title)) = rows.get(i) {
            let Some((first, mut old, mut new)) = header(title) else {
                return Self::default();
            };
            let end = first + old;
            let mut append = old == 0;
            let mut deleted = false;
            i += 1;
            // Consume exactly the declared rows on each side. In particular,
            // "--- text" and "+++ text" can be ordinary patch contents.
            while let Some(&(_, row)) = rows.get(i) {
                if row == "\\ No newline at end of file" {
                    i += 1;
                    continue;
                }
                if old == 0 && new == 0 {
                    break;
                }
                match row.as_bytes().first() {
                    Some(b' ') if old > 0 && new > 0 => {
                        old -= 1;
                        new -= 1;
                        deleted = false;
                    }
                    Some(b'-') if old > 0 => {
                        old -= 1;
                        deleted = true;
                    }
                    Some(b'+') if new > 0 => {
                        new -= 1;
                        // Appending on the empty last line after context is
                        // also addressable at the old range's exclusive end.
                        append |= old == 0 && !deleted;
                    }
                    _ => return Self::default(),
                }
                i += 1;
            }
            if old != 0 || new != 0 {
                return Self::default();
            }
            let stop = rows.get(i).map_or(body.len(), |&(offset, _)| offset);
            view.blocks.push(start..stop);
            if line.is_some_and(|n| (first..end).contains(&n) || append && n == end) {
                view.current = view.blocks.len();
            }
        }
        view
    }

    pub(super) fn position(&self) -> (usize, usize) {
        (self.current, self.blocks.len())
    }

    pub(super) fn select(&mut self, position: usize) {
        self.current = if position <= self.blocks.len() {
            position
        } else {
            0
        };
    }

    pub(super) fn step(&mut self, delta: i8) {
        let total = self.blocks.len();
        self.current = match delta {
            0 => 0,
            _ if total == 0 => 0,
            1.. if self.current == total => 1,
            1.. => self.current + 1,
            _ if self.current <= 1 => total,
            _ => self.current - 1,
        };
    }

    pub(super) fn render(&self, body: &str) -> String {
        if self.current > 0
            && let Some(prefix) = body.get(..self.blocks[0].start)
            && let Some(block) = body.get(self.blocks[self.current - 1].clone())
        {
            return format!("{prefix}{block}");
        }
        body.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PREFIX: &str = concat!(
        "文件.rs · 2/2 selected\nEdit #1 · Ln 9, Col 1 · Selected\n",
        "@@ -8 +77 @@\nBefore: \"🦀\"\nProposed: \"值\"\n",
        "\nFix names\n2 edits in 1 file · Changes will remain unsaved.\n",
        "\n--- 文件.rs\n+++ 文件.rs\n"
    );
    const FIRST: &str = "@@ -1,3 +1,4 @@\n header\n-🦀\n+值\n+one\n two\n";
    const SECOND: &str =
        "@@ -9 +10 @@\n-old\n\\ No newline at end of file\n+new\n\\ No newline at end of file\n";

    #[test]
    fn selects_original_lines_and_wraps_without_losing_the_preface() {
        let body = format!("{PREFIX}{FIRST}{SECOND}");
        let mut view = Hunks::new(&body, Some(9));
        assert_eq!(view.position(), (2, 2));
        assert_eq!(view.render(&body), format!("{PREFIX}{SECOND}"));
        view.step(1);
        assert_eq!(view.position(), (1, 2));
        assert_eq!(view.render(&body), format!("{PREFIX}{FIRST}"));
        view.step(-1);
        assert_eq!(view.position(), (2, 2));
        view.step(0);
        assert_eq!(view.render(&body), body);
        view.step(-1);
        assert_eq!(view.position(), (2, 2));
        view.select(1);
        assert_eq!(view.position(), (1, 2));
        view.select(usize::MAX);
        assert_eq!(view.position(), (0, 2));
        view.step(1);
        assert_eq!(view.position(), (1, 2));
        assert_eq!(Hunks::new(&body, Some(3)).position(), (1, 2));
        for line in [None, Some(0), Some(4), Some(8), Some(10)] {
            let all = Hunks::new(&body, line);
            assert_eq!(all.position(), (0, 2));
            assert_eq!(all.render(&body), body);
        }
    }

    #[test]
    fn insertion_anchors_include_empty_files_and_trailing_empty_lines() {
        let created = "Create empty file · a\n\n--- /dev/null\n+++ a\n@@ -0,0 +1 @@\n+hello\n";
        assert_eq!(Hunks::new(created, Some(1)).position(), (1, 1));
        let body = concat!(
            "Rename · a → b\nText edits (3) · b\n\n--- a\n+++ b\n",
            "@@ -4,0 +5,2 @@\n+new\n+more\n",
            "@@ -9 +10,0 @@\n-removed\n",
            "@@ -15,2 +16,3 @@\n last\n context\n+appended"
        );
        assert_eq!(Hunks::new(body, Some(4)).position(), (0, 3));
        assert_eq!(Hunks::new(body, Some(5)).position(), (1, 3));
        assert_eq!(Hunks::new(body, Some(9)).position(), (2, 3));
        let last = Hunks::new(body, Some(17));
        assert_eq!(last.position(), (3, 3));
        assert!(last.render(body).ends_with("\n+appended"));
        assert_eq!(Hunks::new(body, Some(18)).position(), (0, 3));
    }

    #[test]
    fn diff_like_content_and_crlf_do_not_create_phantom_hunks() {
        let prefix = "Move · x\r\n--- a\r\n+++ b\r\n";
        let first = "@@ -1,2 +1,2 @@\r\n--- fake\r\n+++ fake\r\n @@ -25 +25 @@\r\n";
        let body = format!("{prefix}{first}{SECOND}");
        let mut view = Hunks::new(&body, Some(25));
        assert_eq!(view.position(), (0, 2));
        view.step(1);
        assert_eq!(view.render(&body), format!("{prefix}{first}"));
        view.step(1);
        assert_eq!(view.render(&body), format!("{prefix}{SECOND}"));
    }

    #[test]
    fn absent_truncated_or_overflowing_diffs_stay_in_full_view() {
        for body in [
            "No effective changes selected for this file.",
            "@@ -1 +1 @@\n-old\n+new\n",
            "--- a\n+++ b\n@@ -3 +4 @@\n-old\n",
            "--- a\n+++ b\n@@ -0 +1 @@\n-old\n+new\n",
            "--- a\n+++ b\n@@ -2,-1 +1 @@\n+new\n",
            "--- a\n+++ b\n@@ -18446744073709551615,2 +1 @@\n-old\n-old\n+new\n",
        ] {
            let mut view = Hunks::new(body, Some(1));
            view.step(1);
            view.step(-1);
            view.select(1);
            assert_eq!(view.position(), (0, 0));
            assert_eq!(view.render(body), body);
        }
    }
}
