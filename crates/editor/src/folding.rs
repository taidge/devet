//! Folding is view-local. Physical line indices and visible rows are both
//! zero-based. A closed region keeps its header on screen. Nested regions keep
//! their own state when their enclosing region is reopened.
use crate::{
    brackets::{Pairs, delimiters},
    model::Document,
    syntax,
};
use std::ops::Range;

// Line starts are relative to their block. Typing at the top of a file
// shifts at most one block's offsets plus one anchor per following block.
const BLOCK: usize = 512;

#[derive(Clone, Copy, Debug)]
struct Region {
    header: usize,
    last: usize,
    parent: Option<usize>,
    closed: bool,
}

#[derive(Clone, Copy)]
struct Gap {
    header: usize,
    last: usize,
    row: usize,
}

#[derive(Clone, Default)]
pub struct Folds {
    // Plain text edits leave the physical-to-visible mapping intact.
    pub(crate) generation: u64,
    source: Option<(u64, u64, usize, usize)>,
    language: String,
    starts: Vec<usize>,
    anchors: Vec<usize>,
    regions: Vec<Region>,
    // Only the outermost collapsed intervals contribute to row mapping.
    gaps: Vec<Gap>,
}

fn stamp(doc: &Document) -> (u64, u64, usize, usize) {
    (
        doc.id,
        doc.revision,
        doc.text.as_ptr() as usize,
        doc.text.len(),
    )
}

impl Folds {
    pub fn current(&self, doc: &Document) -> bool {
        self.source == Some(stamp(doc)) && self.language == doc.language
    }

    pub fn sync(&mut self, doc: &Document) {
        if self.current(doc) {
            return;
        }
        let mut starts = Vec::with_capacity(doc.line_count());
        let mut regions = discover(doc, &mut starts);
        if self.source.is_some_and(|key| key.0 == doc.id) && self.language == doc.language {
            let mut old = self.regions.iter().filter(|r| r.closed).peekable();
            for region in &mut regions {
                while old.peek().is_some_and(|r| r.header < region.header) {
                    old.next();
                }
                region.closed = old
                    .peek()
                    .is_some_and(|r| r.header == region.header && r.last == region.last);
            }
        }
        self.anchors.clear();
        for chunk in starts.chunks_mut(BLOCK) {
            let base = chunk[0];
            self.anchors.push(base);
            for offset in chunk {
                *offset -= base;
            }
        }
        self.starts = starts;
        self.regions = regions;
        self.language.clone_from(&doc.language);
        self.source = Some(stamp(doc));
        self.remap();
    }

    // Ordinary letters can change the delimiter of a raw string or fence.
    // Recheck just the edited line before reusing the structural index.
    fn same_structure(
        &self,
        doc: &Document,
        line: usize,
        range: Range<usize>,
        insert: &str,
    ) -> bool {
        let start = self.start(line).unwrap();
        let end = self.start(line + 1).map_or(doc.text.len(), |n| n - 1);
        let source = &doc.text[start..end];
        // Common typing path. A whole line of word characters and spaces
        // contains no delimiter, including the terminator of a raw string.
        if source
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b' ' | b'\t'))
        {
            return true;
        }
        if source.contains('#') {
            return false; // Editing text before #region can expose a marker.
        }
        let current = doc.line_syntax(start);
        let mut after = current.before;
        let mut edited = String::with_capacity(source.len() - range.len() + insert.len());
        edited.push_str(&doc.text[start..range.start]);
        edited.push_str(insert);
        edited.push_str(&doc.text[range.end..end]);
        let tokens = syntax::tokenize(&edited, &doc.language, &mut after);
        after == current.after
            && delimiters(source, &current.tokens)
                .map(|(_, c)| c)
                .eq(delimiters(&edited, &tokens).map(|(_, c)| c))
    }

    pub fn before_edit(&mut self, doc: &Document, range: Range<usize>, insert: &str) -> bool {
        if !self.current(doc) {
            return false;
        }
        let old = &doc.text[range.clone()];
        let first = self.line_of(range.start);
        let last = self.line_of(range.end);
        let prefix = &doc.text[self.start(first).unwrap()..range.start];
        let plain = |s: &str| {
            s.chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '\t'))
        };
        if plain(old)
            && plain(insert)
            && doc.language != "Dockerfile"
            && !prefix.trim().is_empty()
            && self.same_structure(doc, first, range, insert)
        {
            let diff = insert.len() as isize - old.len() as isize;
            if diff != 0 {
                let next = first / BLOCK + 1;
                let end = self.starts.len().min(next * BLOCK);
                for start in self.starts[first + 1..end]
                    .iter_mut()
                    .chain(&mut self.anchors[next..])
                {
                    *start = start.saturating_add_signed(diff);
                }
            }
            return true;
        }
        // Preserve collapsed intervals wholly outside the changed lines.
        let delta = insert.matches('\n').count() as isize - (last - first) as isize;
        for r in self.regions.iter_mut().filter(|r| r.closed) {
            if r.header > last {
                r.header = r.header.saturating_add_signed(delta);
                r.last = r.last.saturating_add_signed(delta);
            } else if r.last >= first {
                r.closed = false;
            }
        }
        false
    }

    pub fn advance(&mut self, doc: &Document) {
        self.source = Some(stamp(doc));
    }

    pub fn line_of(&self, byte: usize) -> usize {
        let block = self.anchors.partition_point(|&s| s <= byte) - 1;
        let base = block * BLOCK;
        let local = byte - self.anchors[block];
        base + self.starts[base..(base + BLOCK).min(self.starts.len())]
            .partition_point(|&s| s <= local)
            - 1
    }

    pub fn start(&self, physical: usize) -> Option<usize> {
        self.starts
            .get(physical)
            .map(|offset| self.anchors[physical / BLOCK] + offset)
    }

    pub fn visible(&self, line: usize) -> usize {
        let i = self.gaps.partition_point(|g| g.header <= line);
        if i == 0 {
            return line;
        }
        let gap = self.gaps[i - 1];
        gap.row + line.saturating_sub(gap.last)
    }

    pub fn physical(&self, row: usize) -> usize {
        let i = self.gaps.partition_point(|g| g.row < row);
        if i == 0 {
            return row;
        }
        let gap = self.gaps[i - 1];
        row.saturating_add(gap.last - gap.row)
    }

    pub fn hidden(&self, line: usize) -> bool {
        self.physical(self.visible(line)) != line
    }

    pub(crate) fn has_closed(&self) -> bool {
        !self.gaps.is_empty()
    }

    pub(crate) fn closed_offsets(&self) -> Vec<(usize, usize)> {
        if !self.has_closed() {
            return Vec::new();
        }
        self.regions
            .iter()
            .filter(|r| r.closed)
            .map(|r| (self.start(r.header).unwrap(), self.start(r.last).unwrap()))
            .collect()
    }

    // A different pane edited the buffer. A previously closed region may
    // have moved, or another region may now occupy the same line numbers.
    pub(crate) fn restore_closed_offsets(&mut self, offsets: &[(usize, usize)]) {
        if offsets.is_empty() && !self.has_closed() {
            return;
        }
        for r in &mut self.regions {
            r.closed = false;
        }
        for &(first, last) in offsets {
            let header = self.line_of(first);
            if let Ok(i) = self.regions.binary_search_by_key(&header, |r| r.header)
                && self.regions[i].last == self.line_of(last)
            {
                self.regions[i].closed = true;
            }
        }
        self.remap();
    }

    /// All regions in header order, including collapsed and nested regions.
    /// Both endpoints are inclusive, zero-based physical line numbers.
    pub fn regions(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.regions.iter().map(|r| (r.header, r.last))
    }

    /// Expanded scopes containing a visible physical line, outermost first.
    /// As siblings cannot overlap, the last header at or before the line
    /// and its ancestors are the only possible matches.
    pub(crate) fn scope_path(&self, line: usize) -> Vec<usize> {
        let mut index = self
            .regions
            .partition_point(|r| r.header <= line)
            .checked_sub(1);
        let mut path = Vec::new();
        while let Some(i) = index {
            let region = self.regions[i];
            if !region.closed && line <= region.last {
                path.push(region.header);
            }
            index = region.parent;
        }
        path.reverse();
        path
    }

    // Sorted disjoint selections let us find the first endpoint inside
    // each region. Rebuild the visible row map once for the entire set.
    pub(crate) fn reveal_cursors(&mut self, cursors: &[crate::kernel::Cursor]) {
        if !cursors
            .iter()
            .any(|c| self.hidden(self.line_of(c.head)) || self.hidden(self.line_of(c.anchor)))
        {
            return;
        }
        for i in 0..self.regions.len() {
            let r = self.regions[i];
            if !r.closed {
                continue;
            }
            let start = self.start(r.header + 1).unwrap();
            let end = self.start(r.last + 1).unwrap_or(usize::MAX);
            let j = cursors.partition_point(|c| c.range().end < start);
            if cursors
                .get(j)
                .is_some_and(|c| (start..end).contains(&c.head) || (start..end).contains(&c.anchor))
            {
                self.regions[i].closed = false;
            }
        }
        self.remap();
    }

    fn remap(&mut self) {
        // A minimap may outlive a swap of otherwise identical split views.
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.generation = NEXT.fetch_add(1, Ordering::Relaxed);
        self.gaps.clear();
        let mut removed = 0;
        for r in self.regions.iter().filter(|r| r.closed) {
            if self.gaps.last().is_some_and(|g| g.last >= r.header) {
                continue;
            }
            self.gaps.push(Gap {
                header: r.header,
                last: r.last,
                row: r.header - removed,
            });
            removed += r.last - r.header;
        }
    }

    /// None = no marker, Some(0) = expanded, Some(n) = n hidden lines.
    pub fn marker(&self, line: usize) -> Option<usize> {
        self.regions
            .binary_search_by_key(&line, |r| r.header)
            .ok()
            .map(|i| {
                let r = self.regions[i];
                if r.closed { r.last - r.header } else { 0 }
            })
    }

    pub fn command(&mut self, line: usize, command: &str) -> bool {
        match command {
            "foldAll" | "unfoldAll" => {
                let close = command == "foldAll";
                if !self.regions.iter().any(|r| r.closed != close) {
                    return false;
                }
                for r in &mut self.regions {
                    r.closed = close;
                }
            }
            "fold" | "unfold" => {
                let i = self.regions.partition_point(|r| r.header <= line);
                let Some(region) = self.regions[..i]
                    .iter_mut()
                    .rev()
                    .find(|r| r.last >= line && (command == "fold" || r.closed))
                else {
                    return false;
                };
                region.closed = !region.closed;
            }
            _ => return false,
        }
        self.remap();
        true
    }

    /// Open every ancestor of the requested position, leaving siblings alone.
    pub fn reveal(&mut self, line: usize) -> bool {
        if !self.hidden(line) {
            return false;
        }
        for r in self.regions.iter_mut().take_while(|r| r.header < line) {
            if line <= r.last {
                r.closed = false;
            }
        }
        self.remap();
        true
    }
}

#[derive(Default)]
struct Scan {
    markers: Vec<usize>,
    indents: Vec<(usize, usize)>,
    previous: Option<(usize, usize)>,
    // header, last hidden line, priority (explicit regions outrank indentation)
    candidates: Vec<(usize, usize, u8)>,
}

impl Scan {
    fn indent(&mut self, line: usize, indent: usize) {
        if let Some((previous, width)) = self.previous {
            while self.indents.last().is_some_and(|&(_, i)| i >= indent) {
                let (header, _) = self.indents.pop().unwrap();
                self.candidates.push((header, previous, 0));
            }
            if width < indent {
                self.indents.push((previous, width));
            }
        }
        self.previous = Some((line, indent));
    }
}

/// Prefer a bracket under the caret, then one immediately before it, then
/// the enclosing pair. In open space, jump to the next bracket.
pub(crate) fn matching_bracket(doc: &Document, at: usize) -> Option<usize> {
    let mut pairs = Pairs::default();
    let (mut previous, mut enclosing, mut next) = (None, None, None);
    for syntax in doc.structural_lines() {
        let offset = syntax.offset;
        if syntax.fence_boundary() {
            pairs = Pairs::default();

            continue;
        }
        for (local, c) in syntax.delimiters() {
            let end = offset + local;
            if end > at && next.is_none() {
                next = Some(end);
            }
            if let Some(start) = pairs.pair(c, end) {
                if at == start {
                    return Some(end);
                } else if at == end {
                    return Some(start);
                } else if at == start + 1 {
                    previous = Some(end);
                } else if at == end + 1 {
                    previous = Some(start);
                } else if start < at && at < end && enclosing.is_none() {
                    enclosing = Some(end);
                }
            }
        }
    }
    previous.or(enclosing).or(next)
}

fn is_section_header(body: &str, language: &str) -> bool {
    match language {
        "TOML" | "INI" if body.starts_with('[') => {
            let marker = if language == "TOML" && body.starts_with("[[") {
                "]]"
            } else {
                "]"
            };
            let forbidden: &[char] = if language == "TOML" {
                &['"', '\'', '#', '[']
            } else {
                &['#', ';', '[']
            };
            body[marker.len()..].find(marker).is_some_and(|end| {
                let inner = &body[marker.len()..marker.len() + end];
                let tail = body[2 * marker.len() + end..].trim_start();
                !inner.trim().is_empty()
                    && !inner.contains(forbidden)
                    && (tail.is_empty()
                        || tail.starts_with('#')
                        || (language == "INI" && tail.starts_with(';')))
            })
        }
        "Dockerfile" => body
            .split_ascii_whitespace()
            .next()
            .is_some_and(|word| word.eq_ignore_ascii_case("from")),
        _ => false,
    }
}

fn discover(doc: &Document, starts: &mut Vec<usize>) -> Vec<Region> {
    let mut scan = Scan::default();
    let mut pairs = Pairs::default();
    let mut comment_start = None;
    let mut fence_start = None;
    let mut section_start: Option<usize> = None;
    let mut last_non_empty: Option<usize> = None;
    for (line, syntax) in doc.structural_lines().enumerate() {
        starts.push(syntax.offset);
        let source = syntax.source;

        let body = source.trim_start_matches([' ', '\t']);
        let fence = syntax.fence_boundary();
        if fence {
            // A fenced snippet has its own lexical and delimiter scope.
            pairs = Pairs::default();
            comment_start = None;
            section_start = None;
            scan.markers.clear();
            if syntax.enters_fence() {
                fence_start = Some(line);
            } else if let Some(start) = fence_start.take() {
                scan.candidates.push((start, line - 1, 2));
            }
        } else if !syntax.in_comment() && syntax.ends_in_comment() {
            comment_start = Some(line);
        } else if syntax.in_comment()
            && !syntax.ends_in_comment()
            && let Some(start) = comment_start.take()
        {
            scan.candidates.push((start, line, 2));
        }
        if body.is_empty() {
            continue;
        }
        if !fence
            && !syntax.in_comment()
            && !syntax.in_string()
            && is_section_header(body, &doc.language)
            && let Some(prev) = section_start.replace(line)
            && let Some(end) = last_non_empty.filter(|&end| end > prev)
        {
            scan.candidates.push((prev, end, 1));
        }
        last_non_empty = Some(line);
        if fence || !syntax.in_comment() && !syntax.in_string() {
            let indent = source[..source.len() - body.len()]
                .bytes()
                .fold(0, |col, b| col + if b == b'\t' { 4 } else { 1 });
            scan.indent(line, indent);
            let marker = body.strip_prefix("//").unwrap_or(body).trim_start();
            match marker.split_ascii_whitespace().next() {
                Some("#region") => scan.markers.push(line),
                Some("#endregion") => {
                    if let Some(start) = scan.markers.pop() {
                        scan.candidates.push((start, line, 3));
                    }
                }
                _ => {}
            }
        }
        if !fence && (doc.language != "Markdown" || syntax.in_fence()) {
            for (_, c) in syntax.delimiters() {
                if let Some(start) = pairs.pair(c, line)
                    && line > start + 1
                {
                    // As in RSCode, the closing brace remains visible.
                    scan.candidates.push((start, line - 1, 1));
                }
            }
        }
    }
    if let Some(prev) = section_start
        && let Some(end) = last_non_empty.filter(|&end| end > prev)
    {
        scan.candidates.push((prev, end, 1));
    }
    scan.indent(starts.len(), 0);
    scan.candidates
        .sort_unstable_by_key(|&(start, last, priority)| {
            (start, std::cmp::Reverse((priority, last)))
        });
    let mut regions: Vec<Region> = Vec::new();
    let mut ancestors: Vec<usize> = Vec::new();
    for (header, last, _) in scan.candidates {
        if header >= last || regions.last().is_some_and(|r| r.header == header) {
            continue;
        }
        while ancestors.last().is_some_and(|&i| regions[i].last < header) {
            ancestors.pop();
        }
        if ancestors.last().is_some_and(|&i| regions[i].last < last) {
            continue;
        }
        let parent = ancestors.last().copied();
        ancestors.push(regions.len());
        regions.push(Region {
            header,
            last,
            parent,
            closed: false,
        });
    }
    regions
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        kernel::{Editor, Motion},
        model::Tabs,
    };

    fn document(path: &str, source: &str) -> Document {
        let mut tabs = Tabs::default();
        tabs.open(path.into(), source.into());
        tabs.docs.pop().unwrap()
    }

    #[test]
    fn editing_raw_delimiter_letters_recomputes_folds_and_jump_after_undo() {
        let mut doc = document(
            "x.cpp",
            "auto text = R\"tag(\n)tag\";\nfn() {\nwork();\n}\n",
        );
        let mut ed = Editor::default();
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(2), Some(0));
        let closing = doc.text.find(")tag").unwrap();
        ed.set_head(closing + 2, false);
        ed.insert(&mut doc, "x");
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(2), None);
        assert_eq!(matching_bracket(&doc, doc.text.find('{').unwrap()), None);
        ed.undo(&mut doc);
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(2), Some(0));
        assert_eq!(
            matching_bracket(&doc, doc.text.find('{').unwrap()),
            doc.text.find('}')
        );
        ed.redo(&mut doc);
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(2), None);
    }

    #[test]
    fn equal_end_state_is_not_enough_when_an_edit_exposes_braces() {
        let mut doc = document("x.rs", "/* { */\nfoo();\n}");
        let mut ed = Editor::default();
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(0), None);
        ed.set_head(1, false);
        ed.insert(&mut doc, "x");
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(0), Some(0));
        ed.undo(&mut doc);
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(0), None);
    }

    #[test]
    fn markdown_fences_and_nested_comments_own_independent_regions() {
        let doc = document(
            "x.md",
            "~~~rust\nfn f() {\n/* outer\n/* inner */\n}\n*/\n}\n~~~\n{\ntext\n}",
        );
        let mut ed = Editor::default();
        ed.resync(&doc);
        assert_eq!(
            ed.folds.regions().collect::<Vec<_>>(),
            [(0, 6), (1, 5), (2, 5)]
        );
        assert_eq!(
            matching_bracket(&doc, doc.text.find('{').unwrap()),
            doc.text.find("}\n~~~")
        );
        let doc = document("x.html", "<!--\n}\n-->\n<p />");
        ed.resync(&doc);
        assert_eq!(ed.folds.regions().collect::<Vec<_>>(), [(0, 2)]);
    }

    #[test]
    fn braces_ignore_comments_strings_and_rust_lifetimes() {
        let doc = document(
            "a.rs",
            r#"fn f<'a>() {
println!("}");
/*
}
*/
x(); // }
}
next();"#,
        );
        let mut ed = Editor::default();
        assert!(ed.fold_command(&doc, "foldAll"));
        assert_eq!(ed.folds.marker(0), Some(5));
        assert_eq!(ed.folds.marker(2), Some(2));
        assert_eq!(ed.folds.physical(1), 6);
        assert!(ed.fold_command(&doc, "unfold"));
        assert_eq!(ed.folds.visible(6), 4);
        assert!(ed.fold_command(&doc, "unfoldAll"));
        assert_eq!(ed.folds.visible(6), 6);
    }

    #[test]
    fn nested_folds_jump_find_and_navigation_use_visible_rows() {
        let doc = document(
            "a.py",
            "def f():\n    if arg:\n        work()\n    done()\n\ndef g():\n    other()",
        );
        let mut ed = Editor::default();
        ed.jump(&doc, 3, 2, false);
        assert!(ed.fold_command(&doc, "fold"));
        assert_eq!(ed.cursor(&doc).0, 2);
        assert!(ed.fold_command(&doc, "foldAll"));
        assert_eq!(ed.cursor(&doc).0, 1);
        ed.move_cursor(&doc, Motion::Down, false, 4);
        assert_eq!(ed.cursor(&doc).0, 5);
        ed.move_cursor(&doc, Motion::PageDown, false, 4);
        assert_eq!(ed.cursor(&doc).0, 6);
        ed.move_cursor(&doc, Motion::PageUp, false, 2);
        assert_eq!(ed.cursor(&doc).0, 1);
        assert!(ed.find(&doc, "work", false));
        assert_eq!(ed.folds.marker(0), Some(0));
        assert_eq!(ed.folds.marker(1), Some(0));
        assert_eq!(ed.folds.marker(5), Some(1));
        ed.jump(&doc, 7, 6, false);
        assert_eq!(ed.folds.marker(5), Some(0));
        assert_eq!(ed.cursor(&doc), (7, 6));
    }

    #[test]
    fn edit_before_region_rebases_header_and_line_index() {
        let mut doc = document(
            "a.rs",
            &format!(
                "a\n// #region A\nlet n = 1;\n// #endregion\n{}",
                "b\n".repeat(BLOCK * 3)
            ),
        );
        let mut ed = Editor::default();
        assert!(ed.fold_command(&doc, "foldAll"));
        ed.insert(&mut doc, "before\n");
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(2), Some(2));
        ed.jump(&doc, 2, 2, false);
        ed.insert(&mut doc, "猫");
        assert!(ed.folds.current(&doc));
        let check = |ed: &Editor, doc: &Document| {
            let mut start = 0;
            for (i, line) in doc.text.split('\n').enumerate() {
                assert_eq!(ed.folds.start(i), Some(start));
                assert_eq!(ed.folds.line_of(start), i);
                start += line.len() + 1;
            }
        };
        check(&ed, &doc);
        ed.undo(&mut doc);
        check(&ed, &doc);
        ed.undo(&mut doc);
        ed.resync(&doc);
        assert_eq!(ed.folds.marker(1), Some(2));
        check(&ed, &doc);
    }

    #[test]
    fn panes_swap_view_not_history_and_clamp_stale_positions() {
        let mut doc = document("a.rs", "main {\nabc\n}\n");
        let (mut ed, mut peer) = (Editor::default(), Editor::default());
        ed.insert(&mut doc, "fn ");
        assert!(ed.fold_command(&doc, "fold"));
        peer.jump(&doc, 2, 1, false);
        ed.swap_view(&mut peer);
        assert_eq!(ed.folds.marker(0), Some(0));
        assert_eq!(peer.folds.marker(0), Some(1));
        ed.undo(&mut doc);
        assert_eq!(doc.text, "main {\nabc\n}\n");
        ed.select_all(&doc);
        ed.insert(&mut doc, "👩‍💻");
        peer.resync(&doc);
        assert_eq!(peer.head, 0); // Previous byte 3 was inside the first scalar.
        assert_eq!(peer.anchor, peer.head);
        assert_eq!(peer.folds.marker(0), None);
    }

    #[test]
    fn devops_configs_detect_languages_and_fold_sections_stages_and_nginx_blocks() {
        let systemd = document(
            "/etc/systemd/system/arcnix.service",
            "[Unit]\nDescription=Arcnix\n\n[Service]\nExecStart=/usr/bin/arcnix\nRestart=always\n\n[Install]\nWantedBy=multi-user.target\n",
        );
        assert_eq!(systemd.language, "INI");
        assert_eq!(systemd.title, "arcnix.service");
        let mut ed = Editor::default();
        ed.resync(&systemd);
        assert_eq!(
            ed.folds.regions().collect::<Vec<_>>(),
            [(0, 1), (3, 5), (7, 8)]
        );

        let toml = document(
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[[bin]]\nname = \"demo\"\n",
        );
        ed.resync(&toml);
        assert_eq!(ed.folds.regions().collect::<Vec<_>>(), [(0, 2), (4, 5)]);

        let docker = document(
            "Dockerfile.prod",
            "FROM rust:1.100 AS builder\nWORKDIR /src\nRUN cargo build --release\n\nFROM debian:bookworm-slim\nCOPY --from=builder /src/target/release/app /app\n",
        );
        assert_eq!(docker.language, "Dockerfile");
        ed.resync(&docker);
        assert_eq!(ed.folds.regions().collect::<Vec<_>>(), [(0, 2), (4, 5)]);

        // Unbalanced `{` inside `#` comments no longer corrupts Nginx block folding.
        let nginx = document(
            "/etc/myapp/proxy.conf",
            "# ignore stray { in comment\nserver {\n    listen 443 ssl;\n    location /api {\n        proxy_pass http://127.0.0.1:8080;\n    }\n}\n",
        );
        assert_eq!(nginx.language, "Nginx");
        ed.resync(&nginx);
        assert_eq!(ed.folds.regions().collect::<Vec<_>>(), [(1, 5), (3, 4)]);

        let shebang = Document::untitled(99, "#!/usr/bin/env bash\necho ok\n");
        assert_eq!(shebang.language, "Shell");
        assert_eq!(
            crate::model::language(std::path::Path::new("/work/.env.production")),
            "Shell"
        );
    }
}
