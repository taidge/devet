//! The editor uses LF and UTF-16 offsets. Disk snapshots preserve UTF-8 BOM and
//! the original terminator of each line, including in mixed-ending files.

use devet_search_document::Config;
use std::ops::Range;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct Change {
    pub from: usize,
    pub to: usize,
    pub insert: String,
}

/// Ranges in the original file's UTF-8 bytes including BOM and CRLF.
pub type RawEdit = (std::ops::Range<usize>, String);
pub(crate) type EditParts = Vec<(usize, usize, usize)>;

#[derive(Clone, Debug)]
pub(crate) struct LineRevision {
    text: String,
    endings: Vec<Ending>,
    shifts: Vec<(usize, usize, usize)>,
    workspace_span: Option<(usize, usize, usize)>,
}
impl LineRevision {
    pub(crate) fn restores_workspace(&self, target: &str) -> bool {
        self.workspace_span.is_some() && self.text == target
    }

    pub(crate) fn bytes(&self) -> usize {
        self.text.len()
            + self.endings.len()
            + self.shifts.len() * std::mem::size_of::<(usize, usize, usize)>()
    }
}

/// A move, copy or undo of a copy. Both positions refer to the same
/// pre-edit snapshot. Keep the exact terminators of the pasted fragment.
#[derive(Clone, Debug)]
pub(crate) struct DragEdit {
    cut: Option<Range<usize>>,
    paste: Option<(usize, String, Vec<Ending>)>,
}

impl DragEdit {
    pub(crate) fn bytes(&self) -> usize {
        self.paste
            .as_ref()
            .map_or(0, |(_, text, ends)| text.len() + ends.len())
    }

    pub(crate) fn ranges(&self) -> impl Iterator<Item = (Range<usize>, usize)> {
        let cut = self.cut.clone().map(|range| (range, 0));
        let paste = self
            .paste
            .as_ref()
            .map(|(at, text, _)| (*at..*at, text.len()));
        let mut ranges = [cut, paste];
        if let [Some((cut, _)), Some((paste, _))] = &ranges
            && paste.start < cut.start
        {
            ranges.swap(0, 1);
        }
        ranges.into_iter().flatten()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Ending {
    #[default]
    Lf,
    CrLf,
    Cr,
}

/// Only the terminators that a span actually removed. The common inline
/// edit has an empty slice and needs no additional allocation.
#[derive(Clone, Debug, Default)]
pub(crate) struct SpanEndings(Box<[Ending]>);

impl SpanEndings {
    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of_val(&*self.0)
    }
}

impl Ending {
    fn bytes(self) -> &'static str {
        match self {
            Self::Lf => "\n",
            Self::CrLf => "\r\n",
            Self::Cr => "\r",
        }
    }
}

fn normalize(raw: &str) -> (String, Vec<Ending>) {
    let mut text = String::with_capacity(raw.len());
    let mut endings = Vec::new();
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        let ending = match ch {
            '\n' => Ending::Lf,
            '\r' if chars.next_if_eq(&'\n').is_some() => Ending::CrLf,
            '\r' => Ending::Cr,
            _ => {
                text.push(ch);
                continue;
            }
        };
        text.push('\n');
        endings.push(ending);
    }
    (text, endings)
}

// Cache a position near the last edit, so typing does not scan from byte zero.
#[derive(Debug, Clone, Copy, Default)]
struct Position {
    units: usize,
    byte: usize,
    line: usize,
}

impl Position {
    fn advance(&mut self, ch: char) {
        self.units += ch.len_utf16();
        self.byte += ch.len_utf8();
        self.line += usize::from(ch == '\n');
    }

    fn seek(mut self, text: &str, target: usize) -> Result<Self, String> {
        if self.units.saturating_sub(target) > target {
            self = Self::default();
        }
        if target >= self.units {
            for ch in text[self.byte..].chars() {
                if self.units >= target {
                    break;
                }
                self.advance(ch);
            }
        } else {
            for ch in text[..self.byte].chars().rev() {
                if self.units <= target {
                    break;
                }
                self.units -= ch.len_utf16();
                self.byte -= ch.len_utf8();
                self.line -= usize::from(ch == '\n');
            }
        }
        if self.units != target {
            return Err(format!("Invalid UTF-16 offset {target}"));
        }
        Ok(self)
    }
}

#[derive(Clone, Debug)]
pub struct AnchorEdit {
    // One-based lines and UTF-16 columns in transaction application order.
    start: (usize, usize),
    end: (usize, usize),
    inserted_end: (usize, usize),
}

impl AnchorEdit {
    /// An insertion before a token moves its anchor with it. A replacement
    /// containing the token keeps the anchor at the start of the replacement.
    pub fn map(&self, at: (usize, usize)) -> (usize, usize) {
        if at < self.start {
            at
        } else if at < self.end {
            self.start
        } else if at.0 == self.end.0 {
            (
                self.inserted_end.0,
                self.inserted_end.1.saturating_add(at.1 - self.end.1),
            )
        } else {
            (self.inserted_end.0.saturating_add(at.0 - self.end.0), at.1)
        }
    }
}

#[derive(Clone, Debug)]
struct Search {
    config: Config,
    saved_config: Config,
    // Preserve original directive order, unknown fields and line endings
    // while the user is only editing the results.
    saved_header: String,
    // None shares the last saved body. A manual save must not accidentally
    // turn edited results into a new automatic-search baseline.
    generated: Option<String>,
}

impl Search {
    fn new(config: Config, saved_header: String) -> Self {
        Self {
            saved_config: config.clone(),
            config,
            saved_header,
            generated: None,
        }
    }

    fn header(&self, saved: bool) -> std::borrow::Cow<'_, str> {
        if saved || self.config == self.saved_config {
            return self.saved_header.as_str().into();
        }
        let mut header = self.config.header();
        if let Some(at) = self.saved_header.find(['\r', '\n'])
            && self.saved_header.as_bytes()[at] == b'\r'
        {
            let ending = if self.saved_header[at..].starts_with("\r\n") {
                "\r\n"
            } else {
                "\r"
            };
            header = header.replace('\n', ending);
        }
        header.into()
    }

    fn title(&self, path: Option<&Path>) -> String {
        if let Some(path) = path {
            let file = path.file_stem().unwrap_or_default().to_string_lossy();
            return format!("Search: {file}");
        }
        let query = self.config.query.trim();
        if query.is_empty() {
            return "Search".into();
        }
        let mut title: String = query
            .chars()
            .take(12)
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        if let Some((cut, _)) = title.char_indices().nth(9)
            && title.chars().count() == 12
        {
            title.truncate(cut);
            title.push_str("...");
        }
        format!("Search: {title}")
    }
}

#[derive(Clone, Debug)]
pub struct Document {
    pub id: u64,
    pub path: Option<PathBuf>,
    pub title: String,
    pub text: String,
    pub language: String,
    pub(crate) syntax_cache: crate::syntax_cache::Cache,
    pub revision: u64,
    // One-based line anchors and signed displacement for the workbench to
    // consume after a transaction, including undo/redo and workspace edits.
    line_edits: Vec<(usize, usize, usize)>,
    anchor_edits: Option<Vec<AnchorEdit>>,
    saved: String,
    dirty: bool,
    saved_endings: Vec<Ending>,
    endings: Vec<Ending>,
    preferred: Ending,
    bom: bool,
    search: Option<Box<Search>>,
    anchor: Position,
}

impl Document {
    /// Construct a standalone untitled buffer preserving BOM and per-line endings.
    pub fn untitled(id: u64, raw: &str) -> Self {
        Self::new(id, raw)
    }

    /// Construct a standalone path-backed buffer without requiring a `Tabs` container.
    pub fn open(id: u64, path: impl Into<PathBuf>, raw: &str) -> Self {
        Self::load(id, path.into(), raw)
    }

    /// Record the current buffer contents and line endings as saved, optionally updating its path.
    pub fn mark_saved(&mut self, path: Option<PathBuf>) {
        if let Some(path) = path {
            self.set_path(path);
        }
        if let Some(search) = &mut self.search {
            if search.config != search.saved_config {
                search.saved_header = search.header(false).into_owned();
                search.saved_config.clone_from(&search.config);
            }
            if search
                .generated
                .as_ref()
                .is_some_and(|body| body == &self.text)
            {
                search.generated = None;
            } else if search.generated.is_none() && self.saved != self.text {
                search.generated = Some(std::mem::take(&mut self.saved));
            }
        }
        self.saved.clone_from(&self.text);
        self.saved_endings.clone_from(&self.endings);
        self.dirty = false;
    }

    /// Convert a UTF-8 byte offset in `self.text` to a zero-based UTF-16 code-unit offset.
    pub fn utf16_offset(&self, byte: usize) -> Result<usize, String> {
        if byte > self.text.len() || !self.text.is_char_boundary(byte) {
            return Err(format!("Invalid UTF-8 byte offset {byte}"));
        }
        Ok(self.coordinates(byte).1)
    }

    /// Convert a zero-based UTF-16 code-unit offset in `self.text` to a UTF-8 byte offset.
    pub fn byte_offset_from_utf16(&self, units: usize) -> Result<usize, String> {
        self.anchor.seek(&self.text, units).map(|pos| pos.byte)
    }

    fn new(id: u64, raw: &str) -> Self {
        let mut doc = Self::body(
            id,
            raw.strip_prefix('\u{feff}').unwrap_or(raw),
            raw.starts_with('\u{feff}'),
        );
        doc.language = detect_language(None, &doc.text).into();
        doc
    }

    fn body(id: u64, raw: &str, bom: bool) -> Self {
        let (text, endings) = normalize(raw);
        Self {
            id,
            path: None,
            title: format!("Untitled-{id}"),
            language: "Plain Text".into(),
            syntax_cache: Default::default(),
            revision: 0,
            line_edits: Vec::new(),
            anchor_edits: None,
            dirty: false,
            saved: text.clone(),
            saved_endings: endings.clone(),
            preferred: endings.first().copied().unwrap_or_default(),
            text,
            endings,
            bom,
            search: None,
            anchor: Position::default(),
        }
    }

    fn load(id: u64, path: PathBuf, raw: &str) -> Self {
        let mut doc = if devet_search_document::is_search(&path)
            && let Ok((config, body)) = devet_search_document::parse(raw)
        {
            let bom = raw.starts_with('\u{feff}');
            let offset = if bom { 3 } else { 0 };
            let header = &raw[offset..raw.len() - body.len()];
            let mut doc = Self::body(id, body, bom);
            if doc.endings.is_empty() {
                doc.preferred = normalize(header).1.first().copied().unwrap_or_default();
            }
            doc.search = Some(Box::new(Search::new(config, header.to_owned())));
            doc
        } else {
            Self::new(id, raw)
        };
        doc.set_path(path);
        doc
    }

    pub fn search_config(&self) -> Option<&Config> {
        self.search.as_ref().map(|s| &s.config)
    }

    pub fn set_search_config(&mut self, config: Config) {
        let Some(search) = &mut self.search else {
            return;
        };
        if search.config == config {
            return;
        }
        search.config = config;
        self.title = search.title(self.path.as_deref());
        self.revision += 1;
        self.update_dirty();
    }

    pub fn search_body_changed(&self) -> bool {
        self.search
            .as_ref()
            .is_some_and(|s| s.generated.as_ref().unwrap_or(&self.saved) != &self.text)
    }

    fn update_dirty(&mut self) {
        self.dirty =
            self.text != self.saved || self.endings != self.saved_endings || self.query_dirty();
    }

    fn query_dirty(&self) -> bool {
        self.path.is_some()
            && self
                .search
                .as_ref()
                .is_some_and(|s| s.config != s.saved_config)
    }

    pub fn set_path(&mut self, path: PathBuf) {
        let raw_path = path.to_string_lossy();
        let file_name = raw_path
            .rsplit(['/', '\\'])
            .find(|part| !part.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            });
        self.title = file_name;
        self.language = detect_language(Some(&path), &self.text).into();
        if let Some(search) = &self.search {
            self.title = search.title(Some(&path));
            self.language = "Search Result".into();
        }
        self.path = Some(path);
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    /// A saved byte stream must decode into the same editor coordinates.
    /// A newly inserted leading U+FEFF can become a BOM, and adjacent bare
    /// CR and LF terminators can become a single CRLF on the next load.
    pub(crate) fn history_stamp(&self) -> Option<u64> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        if self.dirty || (!self.bom && self.search.is_none() && self.text.starts_with('\u{feff}')) {
            return None;
        }
        if self.endings.contains(&Ending::Cr) {
            let mut after_cr = None;
            for ((byte, _), ending) in self.text.match_indices('\n').zip(&self.endings) {
                if after_cr == Some(byte) && *ending == Ending::Lf {
                    return None;
                }
                after_cr = (*ending == Ending::Cr).then_some(byte + 1);
            }
        }
        let mut stamp = DefaultHasher::new();
        self.bom.hash(&mut stamp);
        self.text.hash(&mut stamp);
        self.endings.hash(&mut stamp);
        Some(stamp.finish())
    }

    pub fn take_line_edits(&mut self) -> Vec<(usize, usize, usize)> {
        std::mem::take(&mut self.line_edits)
    }

    pub fn track_columns(&mut self, active: bool) {
        if active {
            self.anchor_edits.get_or_insert_with(Vec::new);
        } else {
            self.anchor_edits = None;
        }
    }

    pub fn take_anchor_edits(&mut self) -> Vec<AnchorEdit> {
        self.anchor_edits
            .as_mut()
            .map(std::mem::take)
            .unwrap_or_default()
    }

    pub fn line_ending(&self) -> &'static str {
        match self.preferred {
            Ending::Lf => "LF",
            Ending::CrLf => "CRLF",
            Ending::Cr => "CR",
        }
    }

    pub fn has_bom(&self) -> bool {
        self.bom
    }

    pub fn line_count(&self) -> usize {
        self.endings.len() + 1
    }

    fn encode(&self, text: &str, endings: &[Ending], saved: bool) -> String {
        let mut raw = String::with_capacity(text.len() + endings.len());
        if self.bom {
            raw.push('\u{feff}');
        }
        if let Some(search) = &self.search {
            raw.push_str(&search.header(saved));
        }
        let mut lines = text.split('\n');
        raw.push_str(lines.next().unwrap_or_default());
        for (line, ending) in lines.zip(endings) {
            raw.push_str(ending.bytes());
            raw.push_str(line);
        }
        raw
    }

    pub fn disk_text(&self) -> String {
        self.encode(&self.text, &self.endings, false)
    }

    pub fn original(&self) -> String {
        self.encode(&self.saved, &self.saved_endings, true)
    }

    fn body_start(&self) -> usize {
        (if self.bom { 3 } else { 0 }) + self.search.as_ref().map_or(0, |s| s.header(false).len())
    }

    /// Convert sorted, whole result groups to original byte coordinates in
    /// one pass. The regular line transaction preserves untouched terminators.
    pub(crate) fn block_deletions(&self, blocks: &[std::ops::Range<usize>]) -> Vec<RawEdit> {
        let mut extra = self.body_start();
        let mut previous = 0;
        let mut endings = self.endings.iter();
        let mut offset = |at| {
            for _ in self.text[previous..at].matches('\n') {
                if endings.next() == Some(&Ending::CrLf) {
                    extra += 1;
                }
            }
            previous = at;
            at + extra
        };
        blocks
            .iter()
            .map(|r| (offset(r.start)..offset(r.end), String::new()))
            .collect()
    }

    pub(crate) fn replace_raw_lines(
        &mut self,
        changes: Vec<RawEdit>,
    ) -> Result<(LineRevision, EditParts), String> {
        let before = self.disk_text();
        let body_start = self.body_start();
        let mut cursor = body_start;
        let mut output = String::new();
        let mut shifts = vec![];
        let mut parts = Vec::with_capacity(changes.len());
        let normalized_len = |s: &str| s.len() - s.matches("\r\n").count();
        let (mut source, mut target) = (0, 0);
        let mut line = 1;
        let boundary = |i: usize| {
            i == body_start
                || i == before.len()
                || i > 0
                    && (before.as_bytes().get(i - 1) == Some(&b'\n')
                        || before.as_bytes().get(i - 1) == Some(&b'\r')
                            && before.as_bytes().get(i) != Some(&b'\n'))
        };
        let count = |text: &str| {
            text.match_indices(['\r', '\n'])
                .filter(|(at, s)| *s == "\n" || text.as_bytes().get(at + 1) != Some(&b'\n'))
                .count()
        };
        for (range, text) in changes {
            if range.start < cursor
                || !boundary(range.start)
                || !boundary(range.end)
                || (range.end != before.len() && !text.is_empty() && !text.ends_with('\n'))
            {
                return Err("Edits must replace complete lines in document order".into());
            }
            let old = before.get(range.clone()).ok_or("Invalid line span")?;
            let gap = &before[cursor..range.start];
            let unchanged = normalized_len(gap);
            let at = source + unchanged;
            source = at + normalized_len(old);
            target += unchanged + normalized_len(&text);
            parts.push((at, source, target));
            output.push_str(gap);
            output.push_str(&text);
            line += count(gap);
            let (removed, added) = (count(old), count(&text));
            if removed != added {
                shifts.push((line, removed, added));
            }
            line += removed;
            cursor = range.end;
        }
        output.push_str(&before[cursor..]);
        let (text, endings) = normalize(&output);
        shifts.reverse();
        let previous = self.swap_lines(LineRevision {
            text,
            endings,
            shifts,
            workspace_span: None,
        });
        Ok((previous, parts))
    }

    pub(crate) fn workspace_span(&self, target: &str) -> (usize, usize, usize) {
        fn common(a: impl Iterator<Item = char>, b: impl Iterator<Item = char>) -> usize {
            a.zip(b)
                .take_while(|(a, b)| a == b)
                .map(|(a, _)| a.len_utf8())
                .sum()
        }
        let start = common(self.text.chars(), target.chars());
        let tail = common(
            self.text[start..].chars().rev(),
            target[start..].chars().rev(),
        );
        (start, self.text.len() - tail, target.len() - tail)
    }

    /// Account for the BOM and per-line terminators before touching disk.
    pub fn workspace_replacement_size(&self, target: &str) -> usize {
        let next = self.workspace_lines(target, self.workspace_span(target));
        self.body_start()
            + target.len()
            + next.endings.iter().filter(|&&e| e == Ending::CrLf).count()
    }

    /// Retain the exact inverse, even if a workspace edit removes a line
    /// with a non-preferred terminator from an already dirty document.
    pub(crate) fn workspace_lines(
        &self,
        target: &str,
        span: (usize, usize, usize),
    ) -> LineRevision {
        let (start, end, inserted_end) = span;
        let line = self.text[..start].matches('\n').count();
        let removed = self.text[start..end].matches('\n').count();
        let added = target[start..inserted_end].matches('\n').count();
        let mut shifts = Vec::new();
        if removed != added {
            let at_start = start == 0 || self.text.as_bytes()[start - 1] == b'\n';
            shifts.push((line + if at_start { 1 } else { 2 }, removed, added));
        }
        let endings = if target == self.saved {
            self.saved_endings.clone()
        } else {
            let mut endings = self.endings.clone();
            if added < removed {
                endings.drain(line + added..line + removed);
            } else if added > removed {
                let at = line + removed;
                endings.splice(at..at, std::iter::repeat_n(self.preferred, added - removed));
            }
            endings
        };
        LineRevision {
            text: target.to_owned(),
            endings,
            shifts,
            workspace_span: Some(span),
        }
    }

    // Keep an exact snapshot for whole-file transactions. An intervening
    // text edit may normalize line endings, invalidating original byte ranges.
    pub(crate) fn swap_lines(&mut self, mut revision: LineRevision) -> LineRevision {
        std::mem::swap(&mut self.text, &mut revision.text);
        std::mem::swap(&mut self.endings, &mut revision.endings);
        self.anchor = Position::default();
        self.line_edits.extend_from_slice(&revision.shifts);
        if let Some((start, end, inserted_end)) = &mut revision.workspace_span {
            if let Some(edits) = &mut self.anchor_edits {
                let point = |text: &str, at: usize| {
                    let prefix = &text[..at];
                    let col = prefix
                        .rsplit('\n')
                        .next()
                        .unwrap_or("")
                        .encode_utf16()
                        .count();
                    (prefix.matches('\n').count() + 1, col + 1)
                };
                edits.push(AnchorEdit {
                    start: point(&revision.text, *start),
                    end: point(&revision.text, *end),
                    inserted_end: point(&self.text, *inserted_end),
                });
            }
            std::mem::swap(end, inserted_end);
        } else if let Some(edits) = &mut self.anchor_edits {
            edits.extend(
                revision
                    .shifts
                    .iter()
                    .map(|&(line, removed, added)| AnchorEdit {
                        start: (line, 1),
                        end: (line + removed, 1),
                        inserted_end: (line + added, 1),
                    }),
            );
        }
        revision.shifts.reverse();
        for (_, removed, added) in &mut revision.shifts {
            std::mem::swap(removed, added);
        }
        self.update_dirty();
        self.revision += 1;
        revision
    }

    // Convert a byte index near the last edit without decoding the entire file.
    // Both values are zero based and refer to the normalized text.
    pub(crate) fn coordinates(&self, byte: usize) -> (usize, usize) {
        let mut pos = self.anchor;
        if byte < pos.byte && byte < pos.byte - byte {
            pos = Position::default();
        }
        if pos.byte <= byte {
            for ch in self.text[pos.byte..byte].chars() {
                pos.advance(ch);
            }
        } else {
            for ch in self.text[byte..pos.byte].chars() {
                pos.units -= ch.len_utf16();
                pos.line -= usize::from(ch == '\n');
            }
        }
        (pos.line, pos.units)
    }

    fn fragment(&self, range: Range<usize>, at: usize) -> (usize, String, Vec<Ending>) {
        let start = self.coordinates(range.start).0;
        let end = self.coordinates(range.end).0;
        (
            at,
            self.text[range].to_owned(),
            self.endings[start..end].to_vec(),
        )
    }

    pub(crate) fn drag_edit(&self, range: Range<usize>, at: usize, copy: bool) -> DragEdit {
        DragEdit {
            paste: Some(self.fragment(range.clone(), at)),
            cut: (!copy).then_some(range),
        }
    }

    pub(crate) fn apply_drag(&mut self, edit: DragEdit) -> DragEdit {
        // Compute the inverse in post-edit coordinates. Keep these as exact
        // byte ranges even if a new neighbour joins a grapheme at either edge.
        let paste = edit.cut.clone().map(|range| {
            let mut start = range.start;
            if let Some((at, text, _)) = &edit.paste
                && *at < start
            {
                start += text.len();
            }
            self.fragment(range, start)
        });
        let mut changes = Vec::with_capacity(2);
        if let Some(range) = &edit.cut {
            changes.push(Change {
                from: self.coordinates(range.start).1,
                to: self.coordinates(range.end).1,
                insert: String::new(),
            });
        }
        let mut cut = None;
        let mut endings = Vec::new();
        if let Some((at, insert, exact)) = edit.paste {
            let from = self.coordinates(at).1;
            let start = match edit.cut {
                Some(range) if range.end < at => at - range.len(),
                _ => at,
            };
            cut = Some(start..start + insert.len());
            endings = exact;
            changes.push(Change {
                from,
                to: from,
                insert,
            });
            changes.sort_unstable_by_key(|change| change.from);
        }
        self.apply_changes(self.revision, changes, Some(&endings))
            .expect("validated drag uses disjoint ranges from the same document");
        DragEdit { cut, paste }
    }

    pub(crate) fn apply(&mut self, revision: u64, changes: Vec<Change>) -> Result<(), String> {
        self.apply_changes(revision, changes, None)
    }

    pub(crate) fn apply_span(
        &mut self,
        change: Change,
        line: usize,
        old: &str,
        restore: SpanEndings,
    ) -> SpanEndings {
        // apply_changes reuses the first min(removed, added) terminators.
        // The rest must survive saving and reopening with a new preferred EOL.
        let removed = old.matches('\n').count();
        let added = if removed > 0 {
            change.insert.matches('\n').count()
        } else {
            0
        };
        let lost = if removed > added {
            SpanEndings(Box::from(&self.endings[line + added..line + removed]))
        } else {
            SpanEndings::default()
        };
        if restore.0.is_empty() {
            self.apply(self.revision, vec![change])
        } else {
            self.apply_changes(self.revision, vec![change], Some(&restore.0))
        }
        .expect("local edit uses current revision and valid byte boundaries");
        lost
    }

    fn apply_changes(
        &mut self,
        revision: u64,
        changes: Vec<Change>,
        exact_endings: Option<&[Ending]>,
    ) -> Result<(), String> {
        if revision != self.revision {
            return Err("Edit is out of sync with document".into());
        }
        // Validate the entire transaction against the old text before mutating it.
        let mut edits = Vec::with_capacity(changes.len());
        let mut pos = self.anchor;
        let mut last = 0;
        for change in changes {
            if change.from < last || change.to < change.from {
                return Err("Overlapping or reversed edits".into());
            }
            let start = pos.seek(&self.text, change.from)?;
            let end = start.seek(&self.text, change.to)?;
            let insert = if change.insert.contains('\r') {
                normalize(&change.insert).0
            } else {
                change.insert
            };
            edits.push((start, end, insert));
            pos = end;
            last = change.to;
        }
        let old_len = self.text.len();
        let prefix = edits.first().map_or(old_len, |e| e.0.byte);
        let suffix = edits.last().map_or(0, |e| old_len - e.1.byte);
        for (start, end, insert) in edits.into_iter().rev() {
            self.anchor = start;
            for ch in insert.chars() {
                self.anchor.advance(ch);
            }
            if let Some(edits) = &mut self.anchor_edits {
                let tail = |s: &str| s.rsplit('\n').next().unwrap_or("").encode_utf16().count();
                let col = tail(&self.text[..start.byte]) + 1;
                let end_col = if start.line == end.line {
                    col + (end.units - start.units)
                } else {
                    tail(&self.text[..end.byte]) + 1
                };
                let next_col = if self.anchor.line == start.line {
                    col + (self.anchor.units - start.units)
                } else {
                    tail(&insert) + 1
                };
                edits.push(AnchorEdit {
                    start: (start.line + 1, col),
                    end: (end.line + 1, end_col),
                    inserted_end: (self.anchor.line + 1, next_col),
                });
            }
            // Reuse existing terminators for lines replaced in place.
            if self.anchor.line != end.line {
                let at_start = start.byte == 0 || self.text.as_bytes()[start.byte - 1] == b'\n';
                let first = start.line + if at_start { 1 } else { 2 };
                self.line_edits
                    .push((first, end.line - start.line, self.anchor.line - start.line));
            }
            if self.anchor.line > end.line
                && let Some(exact) = exact_endings
            {
                debug_assert_eq!(exact.len(), self.anchor.line - end.line);
                self.endings
                    .splice(end.line..end.line, exact.iter().copied());
            } else if self.anchor.line > end.line {
                self.endings.splice(
                    end.line..end.line,
                    std::iter::repeat_n(self.preferred, self.anchor.line - end.line),
                );
            } else if self.anchor.line < end.line {
                self.endings.drain(self.anchor.line..end.line);
            }
            self.text.replace_range(start.byte..end.byte, &insert);
        }
        self.syntax_cache
            .edited(self.revision, old_len, self.text.len(), prefix, suffix);
        if exact_endings.is_some() {
            // Even equal LF-normalized strings can have different terminators.
            self.update_dirty();
        } else if self.text == self.saved {
            // Undo to the saved contents also restores mixed line endings.
            self.endings.clone_from(&self.saved_endings);
            self.dirty = self.query_dirty();
        } else {
            self.dirty = true;
        }
        self.revision += 1;
        Ok(())
    }
}

#[derive(Clone, Default, Debug)]
pub struct Tabs {
    pub docs: Vec<Document>,
    pub active: Option<u64>,
    last_id: u64,
}

impl Tabs {
    pub fn reload(&mut self, id: u64, raw: &str) {
        if self.docs.iter().any(|d| d.id == id && !d.dirty()) {
            self.revert(id, raw);
        }
    }

    /// Replace a saved buffer after the caller confirms discarding any edits.
    pub fn revert(&mut self, id: u64, raw: &str) {
        if let Some(doc) = self.docs.iter_mut().find(|d| d.id == id)
            && let Some(path) = doc.path.clone()
        {
            let mut updated = Document::load(id, path, raw);
            updated.revision = doc.revision + 1;
            *doc = updated;
        }
    }
    pub fn current(&self) -> Option<&Document> {
        let id = self.active?;
        self.docs.iter().find(|doc| doc.id == id)
    }

    pub fn find_path(&self, path: &Path) -> Option<u64> {
        self.docs
            .iter()
            .find(|doc| {
                doc.path.as_deref().is_some_and(|p| {
                    p == path
                        || (cfg!(windows) && p.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
                })
            })
            .map(|doc| doc.id)
    }

    pub fn open(&mut self, path: PathBuf, raw: String) -> u64 {
        if let Some(id) = self.find_path(&path) {
            self.active = Some(id);
            return id;
        }
        self.push(Some(path), &raw)
    }

    /// Reserve an identity without publishing a tab or changing focus.
    pub fn preview(&mut self, path: PathBuf, raw: String) -> Document {
        self.last_id += 1;
        Document::load(self.last_id, path, &raw)
    }

    /// Publish the exact buffer used by the preview, including unsaved edits.
    /// The caller still owns the document if another tab won the race.
    #[allow(clippy::result_large_err)]
    pub fn adopt_preview(&mut self, document: Document) -> Result<u64, Document> {
        let id = document.id;
        if id == 0
            || id > self.last_id
            || self.docs.iter().any(|d| d.id == id)
            || document
                .path
                .as_deref()
                .is_none_or(|p| self.find_path(p).is_some())
        {
            return Err(document);
        }
        self.docs.push(document);
        Ok(id)
    }

    pub fn new_file(&mut self) -> u64 {
        self.push(None, "")
    }

    pub fn new_search(&mut self, config: Config, body: &str) -> u64 {
        self.last_id += 1;
        let mut doc = Document::body(self.last_id, body, false);
        let header = config.header();
        let search = Search::new(config, header);
        doc.title = search.title(None);
        doc.language = "Search Result".into();
        doc.search = Some(Box::new(search));
        self.docs.push(doc);
        self.active = Some(self.last_id);
        self.last_id
    }

    /// Refresh generated output without changing the saved file snapshot.
    /// The workbench owns the associated editor and discards its old undo stack.
    pub fn search_results(&mut self, id: u64, body: &str) -> Result<(), String> {
        let doc = self
            .docs
            .iter_mut()
            .find(|d| d.id == id)
            .ok_or("Search editor closed")?;
        let search = doc.search.as_mut().ok_or("Not a search editor")?;
        let (text, mut endings) = normalize(body);
        if doc.path.is_some() {
            if text == doc.saved {
                endings.clone_from(&doc.saved_endings);
            } else {
                endings.fill(doc.preferred);
            }
            search.generated = (text != doc.saved).then(|| text.clone());
        } else {
            doc.saved.clone_from(&text);
            doc.saved_endings.clone_from(&endings);
            doc.preferred = endings.first().copied().unwrap_or_default();
            search.generated = None;
            search.saved_header = search.config.header();
            search.saved_config.clone_from(&search.config);
        }
        doc.text = text;
        doc.endings = endings;
        doc.anchor = Position::default();
        doc.line_edits.clear();
        if let Some(edits) = &mut doc.anchor_edits {
            edits.clear();
        }
        doc.update_dirty();
        doc.revision += 1;
        Ok(())
    }

    /// Import an unsaved result without associating it with its source file.
    /// Decode the original bytes to retain the BOM and per-line separators.
    pub fn new_draft(&mut self, raw: &str) -> u64 {
        let id = self.push(None, raw);
        let doc = self.docs.last_mut().unwrap();
        doc.saved.clear();
        doc.saved_endings.clear();
        doc.dirty = !raw.is_empty();
        id
    }

    fn push(&mut self, path: Option<PathBuf>, raw: &str) -> u64 {
        self.last_id += 1;
        let doc = match path {
            Some(path) => Document::load(self.last_id, path, raw),
            None => Document::new(self.last_id, raw),
        };
        self.docs.push(doc);
        self.active = Some(self.last_id);
        self.last_id
    }

    pub fn select(&mut self, id: u64) {
        if self.docs.iter().any(|doc| doc.id == id) {
            self.active = Some(id);
        }
    }

    #[cfg(test)]
    pub fn edit(&mut self, id: u64, revision: u64, changes: Vec<Change>) -> Result<(), String> {
        self.docs
            .iter_mut()
            .find(|doc| doc.id == id)
            .ok_or("Document is no longer open")?
            .apply(revision, changes)
    }

    pub fn saved(&mut self, id: u64, path: PathBuf) {
        if let Some(doc) = self.docs.iter_mut().find(|doc| doc.id == id) {
            doc.mark_saved(Some(path));
        }
    }

    pub fn close(&mut self, id: u64) {
        if let Some(index) = self.docs.iter().position(|doc| doc.id == id) {
            self.docs.remove(index);
            if self.active == Some(id) {
                self.active = self
                    .docs
                    .get(index)
                    .or_else(|| self.docs.last())
                    .map(|doc| doc.id);
            }
        }
    }
}

fn looks_like_nginx(text: &str) -> bool {
    text.lines().take(64).any(|line| {
        let trimmed = line.trim_start();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            return false;
        }
        ["http", "events", "stream", "server", "upstream", "location"]
            .iter()
            .any(|kw| {
                trimmed.strip_prefix(kw).is_some_and(|rest| {
                    let rest = rest.trim_start();
                    rest.starts_with('{')
                        || (*kw == "location" || *kw == "upstream")
                            && !rest.is_empty()
                            && !rest.starts_with('=')
                        || *kw == "location" && rest.starts_with('=') && rest.contains('{')
                })
            })
            || trimmed.starts_with("worker_processes ")
            || trimmed.starts_with("proxy_pass ")
    })
}

fn shebang_language(text: &str) -> Option<&'static str> {
    let first = text.lines().next()?.strip_prefix("#!")?.trim();
    if first.is_empty() || first.len() > 256 {
        return None;
    }
    let lower = first.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '\\'))
        .filter(|s| !s.is_empty())
        .collect();
    if tokens.iter().any(|t| t.starts_with("python")) {
        Some("Python")
    } else if tokens
        .iter()
        .any(|t| matches!(*t, "node" | "nodejs" | "deno" | "bun"))
    {
        Some("JavaScript")
    } else if tokens
        .iter()
        .any(|t| matches!(*t, "sh" | "bash" | "zsh" | "ash" | "dash" | "ksh"))
    {
        Some("Shell")
    } else {
        None
    }
}

/// Detect the syntax dialect from a local or remote path and optional buffer text
/// (covering extensionless DevOps configs, Nginx `.conf` files, and `#!` shebangs).
pub fn detect_language(path: Option<&Path>, text: &str) -> &'static str {
    if let Some(path) = path {
        let by_path = language(path);
        if by_path == "INI"
            && path
                .to_string_lossy()
                .rsplit(['/', '\\'])
                .next()
                .and_then(|name| name.rsplit_once('.'))
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("conf"))
            && looks_like_nginx(text)
        {
            return "Nginx";
        }
        if by_path != "Plain Text" {
            return by_path;
        }
    }
    shebang_language(text).unwrap_or("Plain Text")
}

pub fn language(path: &Path) -> &'static str {
    let full = path.to_string_lossy();
    let lower_full = full.to_ascii_lowercase();
    let name = lower_full
        .rsplit(['/', '\\'])
        .find(|s| !s.is_empty())
        .unwrap_or(lower_full.as_str());
    if matches!(name, "dockerfile" | "containerfile")
        || name.starts_with("dockerfile.")
        || name.starts_with("containerfile.")
    {
        return "Dockerfile";
    }
    if name == "nginx.conf" {
        return "Nginx";
    }
    if matches!(
        name,
        "makefile"
            | "gnumakefile"
            | ".env"
            | ".bashrc"
            | ".bash_profile"
            | ".zshrc"
            | ".profile"
            | ".shinit"
    ) || name.starts_with(".env.")
    {
        return "Shell";
    }
    if matches!(name, ".gitconfig" | ".editorconfig" | ".npmrc") {
        return "INI";
    }
    let ext = name
        .rsplit_once('.')
        .filter(|(stem, _)| !stem.is_empty())
        .map_or("", |(_, ext)| ext);
    match ext {
        "rs" => "Rust",
        "js" | "mjs" | "cjs" => "JavaScript",
        "jsx" => "JSX",
        "ts" | "mts" | "cts" => "TypeScript",
        "tsx" => "TSX",
        "json" | "jsonc" => "JSON",
        "md" | "markdown" | "mdx" => "Markdown",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "py" | "pyw" | "pyi" => "Python",
        "toml" => "TOML",
        "yml" | "yaml" => "YAML",
        "sql" => "SQL",
        "xml" | "svg" => "XML",
        "go" => "Go",
        "c" | "h" => "C",
        "cs" => "C#",
        "cpp" | "cc" | "cxx" | "hpp" | "hxx" => "C++",
        "java" => "Java",
        "sh" | "bash" | "zsh" | "mk" => "Shell",
        "dockerfile" | "containerfile" => "Dockerfile",
        "nginx" | "vhost" => "Nginx",
        "conf"
            if lower_full.contains("/nginx/")
                || lower_full.contains("\\nginx\\")
                || lower_full.contains("sites-available")
                || lower_full.contains("sites-enabled") =>
        {
            "Nginx"
        }
        "ini" | "cfg" | "conf" | "service" | "socket" | "timer" | "target" | "mount"
        | "automount" | "path" | "slice" | "scope" | "network" | "netdev" | "link" => "INI",
        _ => "Plain Text",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn change(from: usize, to: usize, insert: &str) -> Change {
        Change {
            from,
            to,
            insert: insert.into(),
        }
    }

    #[test]
    fn rename_keeps_dirty_buffer_and_revert_explicitly_discards_it() {
        let mut tabs = Tabs::default();
        let id = tabs.open("a.rs".into(), "disk".into());
        tabs.edit(id, 0, vec![change(0, 4, "local")]).unwrap();
        tabs.docs[0].set_path("b.py".into());
        tabs.reload(id, "external");
        let doc = tabs.current().unwrap();
        assert_eq!(doc.text, "local");
        assert!(doc.dirty());
        assert_eq!(doc.title, "b.py");
        assert_eq!(doc.language, "Python");
        tabs.revert(id, "\u{feff}external\r\n");
        let doc = tabs.current().unwrap();
        assert_eq!(doc.id, id);
        assert_eq!(doc.revision, 2);
        assert_eq!(doc.title, "b.py");
        assert_eq!(doc.disk_text(), "\u{feff}external\r\n");
        assert!(!doc.dirty());
    }

    #[test]
    fn batch_offsets_use_old_utf16_coordinates() {
        let mut tabs = Tabs::default();
        let id = tabs.open("code.rs".into(), "a🐈b\r\n文Z".into());
        tabs.edit(id, 0, vec![change(1, 3, "🐾🐾"), change(5, 6, "x\ny")])
            .unwrap();
        let doc = tabs.current().unwrap();
        assert_eq!(doc.revision, 1);
        assert_eq!(doc.text, "a🐾🐾b\nx\nyZ");
        assert_eq!(doc.disk_text(), "a🐾🐾b\r\nx\r\nyZ");
        tabs.edit(id, 1, vec![change(3, 5, "")]).unwrap();
        tabs.edit(id, 2, vec![change(3, 3, "\r\n"), change(3, 3, "!")])
            .unwrap();
        let doc = tabs.current().unwrap();
        assert_eq!(doc.text, "a🐾\n!b\nx\nyZ");
        assert_eq!(doc.disk_text(), "a🐾\r\n!b\r\nx\r\nyZ");
    }

    #[test]
    fn invalid_transaction_never_partially_applies() {
        let mut tabs = Tabs::default();
        let id = tabs.open("a".into(), "a😃b".into());
        for invalid in [
            vec![change(0, 1, "x"), change(2, 3, "y")],
            vec![change(0, 3, "x"), change(1, 4, "y")],
            vec![change(3, 1, "")],
            vec![change(0, 5, "")],
            vec![change(3, 3, "x"), change(1, 1, "y")],
        ] {
            assert!(tabs.edit(id, 0, invalid).is_err());
        }
        assert!(tabs.edit(id, 1, vec![change(0, 1, "x")]).is_err());
        let doc = tabs.current().unwrap();
        assert_eq!(doc.text, "a😃b");
        assert_eq!(doc.revision, 0);
        assert!(!doc.dirty());
    }

    #[test]
    fn mixed_terminators_and_bom_survive_change_save_and_undo() {
        let raw = "\u{feff}a\rb\r\nc\n";
        let mut tabs = Tabs::default();
        let path = PathBuf::from("script.PY");
        let id = tabs.open(path.clone(), raw.into());
        let doc = tabs.current().unwrap();
        assert_eq!(doc.language, "Python");
        assert_eq!(doc.line_ending(), "CR");
        assert!(doc.has_bom());
        assert_eq!(doc.text, "a\nb\nc\n");
        assert_eq!(doc.disk_text(), raw);
        tabs.edit(id, 0, vec![change(0, 1, "A")]).unwrap();
        let doc = tabs.current().unwrap();
        assert!(doc.dirty());
        assert_eq!(doc.original(), raw);
        let updated = "\u{feff}A\rb\r\nc\n";
        assert_eq!(doc.disk_text(), updated);
        tabs.saved(id, path);
        assert!(!tabs.current().unwrap().dirty());
        tabs.edit(id, 1, vec![change(3, 4, "")]).unwrap();
        tabs.edit(id, 2, vec![change(3, 3, "\n")]).unwrap();
        let doc = tabs.current().unwrap();
        assert!(!doc.dirty());
        assert_eq!(doc.original(), updated);
        assert_eq!(doc.disk_text(), updated);
    }

    #[test]
    fn reopen_selects_dirty_tab_and_close_chooses_neighbor() {
        let mut tabs = Tabs::default();
        let first = tabs.new_file();
        let second = tabs.open("b".into(), "before".into());
        let third = tabs.new_file();
        tabs.edit(second, 0, vec![change(0, 6, "after")]).unwrap();
        assert_eq!(tabs.active, Some(third));
        assert_eq!(tabs.open("b".into(), "other".into()), second);
        assert_eq!(tabs.docs.len(), 3);
        assert_eq!(tabs.current().unwrap().text, "after");
        tabs.close(second);
        assert_eq!(tabs.active, Some(third));
        tabs.close(third);
        assert_eq!(tabs.active, Some(first));
        tabs.select(second);
        assert_eq!(tabs.active, Some(first));
        tabs.close(first);
        assert!(tabs.current().is_none());
        assert!(tabs.new_file() > third);
        assert!(tabs.edit(second, 1, vec![change(0, 1, "")]).is_err());
    }

    #[test]
    fn save_as_preserves_revision_and_sets_language() {
        let mut tabs = Tabs::default();
        let id = tabs.new_file();
        assert!(!tabs.current().unwrap().dirty());
        tabs.edit(id, 0, vec![change(0, 0, "a")]).unwrap();
        tabs.saved(id, "editor.tsx".into());
        let doc = tabs.current().unwrap();
        assert_eq!(doc.title, "editor.tsx");
        assert_eq!(doc.language, "TSX");
        assert_eq!(doc.revision, 1);
        assert_eq!(doc.original(), "a");
        assert_eq!(tabs.find_path(Path::new("editor.tsx")), Some(id));
        tabs.edit(id, 1, vec![change(1, 1, "b")]).unwrap();
        assert!(tabs.current().unwrap().dirty());
    }
}
