//! The preview owns only a view. The tab owns the document and its history
//! as soon as an edit needs to survive closing the reference widget.
use super::*;
use crate::lsp::navigation::Range as LspRange;
use std::ops::Range;

pub(super) struct Embedded {
    pub(super) id: u64,
    pub(super) revision: u64,
    pub(super) unpublished: Option<Box<(Document, Editor)>>,
    pub(super) view: Editor,
    pub(super) group: usize,
    // One stable slot per provider location, followed by the optional zone
    // anchor. Invalid provider positions never acquire a highlight by editing.
    pub(super) ranges: Vec<Range<usize>>,
    pub(super) valid: Vec<bool>,
    pub(super) marks: Vec<Range<usize>>,
    pub(super) center: bool,
    pub(super) reveal: bool,
}

impl Embedded {
    pub(super) fn from_ranges(doc: &Document, group: usize, locations: &[LspRange]) -> Self {
        let mut view = Editor::default();
        view.resync(doc);
        let mut ranges = Vec::with_capacity(locations.len());
        let mut valid = Vec::with_capacity(locations.len());
        {
            let decode = highlights::byte_ranges(doc, &view, locations.iter());
            for loc in locations {
                let span = decode(loc);
                valid.push(span.is_some());
                ranges.push(span.unwrap_or_default());
            }
        }
        Self {
            id: doc.id,
            revision: doc.revision,
            unpublished: None,
            view,
            group,
            ranges,
            valid,
            marks: Vec::new(),
            center: true,
            reveal: true,
        }
    }
    pub(super) fn mark(&mut self, count: usize) {
        self.marks.clear();
        for (span, &valid) in self.ranges[..count].iter().zip(&self.valid) {
            if valid && !span.is_empty() {
                self.marks.push(span.clone());
            }
        }
        self.marks.sort_unstable_by_key(|span| span.start);
        // The viewport expects end offsets to be monotonic, even for nested
        // provider ranges. Keep the original slots intact for navigation.
        self.marks.dedup_by(|later, earlier| {
            if later.start <= earlier.end {
                earlier.end = earlier.end.max(later.end);
                true
            } else {
                false
            }
        });
    }

    pub(super) fn positions(&self, doc: &Document) -> BTreeMap<usize, (usize, usize)> {
        // Encode all distinct byte offsets in document order. Thousands of
        // occurrences on one long line still require just one UTF-16 scan.
        let mut points = BTreeMap::new();
        for (range, &valid) in self.ranges.iter().zip(&self.valid) {
            if valid {
                points.insert(range.start, (0, 0));
                points.insert(range.end, (0, 0));
            }
        }
        let (mut prev_line, mut prev, mut units) = (usize::MAX, 0, 0);
        for (&byte, pos) in &mut points {
            let line = self.view.folds().line_of(byte);
            if line != prev_line {
                prev = self.view.folds().start(line).unwrap();
                units = 0;
                prev_line = line;
            }
            units += doc.text[prev..byte].encode_utf16().count();
            prev = byte;
            *pos = (line + 1, units + 1);
        }
        points
    }
    pub(super) fn edit<R>(
        &mut self,
        tabs: &mut Tabs,
        editors: &mut HashMap<u64, Editor>,
        action: impl FnOnce(&mut Document, &mut Editor) -> R,
    ) -> Option<(R, bool, bool)> {
        let id = self.id;
        // No pointer to Tabs escapes the callback. The lookup above rules
        // out concurrent adoption or replacing an existing dirty document.
        let private = self.unpublished.is_some();
        let (doc, owner) = if let Some(draft) = self.unpublished.as_mut() {
            (&mut draft.0, &mut draft.1)
        } else {
            (
                tabs.docs.iter_mut().find(|d| d.id == id)?,
                editors.entry(id).or_default(),
            )
        };
        let result = owner.edit_in_view(doc, &mut self.view, &mut self.ranges, action);
        self.reveal = true;
        if doc.revision == self.revision {
            return Some((result, false, false));
        }
        if private {
            let (doc, history) = *self.unpublished.take().unwrap();
            if let Err(doc) = tabs.adopt_preview(doc) {
                self.unpublished = Some(Box::new((doc, history)));

                return None;
            }
            editors.insert(id, history);
        }
        Some((result, true, private))
    }
}
