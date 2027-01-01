//! Inline breakpoints share the editor's injected cells with language hints.
//! Hit testing uses the final painted row, including sticky rows and lenses.
use super::*;

pub(super) const CELLS: usize = Inlay::SLOT_CELLS;

#[derive(Clone, Copy)]
pub(super) struct Points {
    marks: Cage<Vec<InlineMark>>,
    cache: Cage<Option<Arc<Projection>>>,
}

pub(super) struct Projection {
    version: (u64, u64, usize, usize),
    bytes: Vec<usize>,
    marks: Vec<InlineMark>,
}

impl Projection {
    fn version(doc: &Document) -> (u64, u64, usize, usize) {
        (
            doc.id,
            doc.revision,
            doc.text.as_ptr() as usize,
            doc.text.len(),
        )
    }

    fn new(doc: &Document, ed: &Editor, marks: &[InlineMark]) -> Self {
        let mut bytes = Vec::with_capacity(marks.len());
        let mut visible = Vec::with_capacity(marks.len());
        // Walk each marked source line once. Never round an adapter column
        // inside a surrogate pair or combining character to another location.
        for group in marks.chunk_by(|a, b| a.line == b.line) {
            let line = group[0].line;
            let Some(mut byte) = line.checked_sub(1).and_then(|i| ed.folds().start(i)) else {
                continue;
            };
            let end = ed.folds().start(line).map_or(doc.text.len(), |b| b - 1);
            let mut glyphs = doc.text[byte..end].graphemes(true);
            let mut column = 1;
            for &mark in group {
                while column < mark.column {
                    let Some(glyph) = glyphs.next() else { break };
                    column += glyph.encode_utf16().count();
                    byte += glyph.len();
                }
                if column == mark.column {
                    bytes.push(byte);
                    visible.push(mark);
                }
            }
        }
        Self {
            version: Self::version(doc),
            bytes,
            marks: visible,
        }
    }

    pub(super) fn at(&self, byte: usize) -> Option<InlineMark> {
        self.bytes.binary_search(&byte).ok().map(|i| self.marks[i])
    }
}

impl Points {
    pub(super) fn new(s: &Scope) -> Self {
        Self {
            marks: s.cage(Vec::new()),
            cache: s.cage(None),
        }
    }

    pub(super) fn project(self, doc: &Document, ed: &mut Editor) -> Option<Arc<Projection>> {
        if self.marks.with_untracked(Vec::is_empty) {
            ed.set_inline_slots(doc, &[]);
            return None;
        }
        let projection = self
            .cache
            .get_untracked()
            .filter(|p| p.version == Projection::version(doc))
            .unwrap_or_else(|| {
                let p = self
                    .marks
                    .with_untracked(|marks| Arc::new(Projection::new(doc, ed, marks)));
                self.cache.revise(|cache| *cache = Some(p.clone()));
                p
            });
        ed.set_inline_slots(doc, &projection.bytes);
        Some(projection)
    }
}

impl Viewport {
    pub(crate) fn set_inline_points(self, mut marks: Vec<InlineMark>) {
        marks.sort_by_key(|m| (m.line, m.column, m.kind == InlineKind::Candidate));
        marks.dedup_by_key(|m| (m.line, m.column));
        let points = self.inline_points;
        if !points.marks.with_untracked(|old| *old == marks) {
            points.marks.revise(|old| *old = marks);
            points.cache.revise(|cache| *cache = None);
        }
    }

    pub(crate) fn inline_point_at(self, px: f64, py: f64) -> Option<InlineMark> {
        if !px.is_finite() || !py.is_finite() || px < GUTTER || py < TOP {
            return None;
        }
        self.lines.with_untracked(|lines| {
            let row = lines.get(((py - TOP) / LINE) as usize)?;
            row.inline_points
                .iter()
                .find_map(|&(col, mark)| (x(col)..x(col + CELLS)).contains(&px).then_some(mark))
        })
    }

    #[cfg(test)]
    pub(crate) fn painted_inline_point(self, line: usize, column: usize) -> Option<(f64, f64)> {
        self.lines.with_untracked(|lines| {
            lines.iter().enumerate().find_map(|(i, row)| {
                let (col, _) = row
                    .inline_points
                    .iter()
                    .find(|(_, m)| m.line == line && m.column == column)?;
                Some((x(*col + 1), TOP + LINE * (i as f64 + 0.5)))
            })
        })
    }
}

pub(super) fn widget(col: usize, kind: InlineKind) -> impl Widget {
    let radius = if kind == InlineKind::Candidate {
        4.
    } else {
        6.
    };
    view()
        .class(match kind {
            InlineKind::Active => "dv-point dv-inline-point",
            InlineKind::Disabled => "dv-point dv-inline-point dv-disabled",
            InlineKind::Waiting => "dv-point dv-inline-point dv-waiting",
            InlineKind::Pending => "dv-point dv-inline-point dv-pending",
            InlineKind::Candidate => "dv-point dv-inline-point dv-candidate",
        })
        .style(
            at(x(col + 1) - radius, LINE * 0.5 - radius)
                .width(Length::Px(radius * 2.))
                .height(Length::Px(radius * 2.)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use InlineKind::*;
    use devet_editor::kernel::InlayPiece;

    fn mark(column: usize, kind: InlineKind) -> InlineMark {
        InlineMark {
            line: 1,
            column,
            kind,
        }
    }

    #[test]
    fn slots_preserve_language_targets_and_require_exact_utf16_boundaries() {
        let app = glory::App::memory();
        let view = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "\t😀e\u{301}中z".into());
        let doc = tabs.current().unwrap();
        let byte = doc.text.find('中').unwrap();
        let mut ed = Editor::default();
        ed.set_head(byte, false);
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![Inlay {
                byte,
                label: "arg".into(),
                tooltip: "parameter".into(),
                kind: 2,
                pieces: vec![InlayPiece {
                    id: 8,
                    part: 2,
                    start: 0,
                    end: 3,
                    link: true,
                }],
            }])),
        );
        view.set_inline_points(vec![
            mark(8, Candidate),
            mark(6, Candidate),
            mark(3, Active),
            mark(6, Waiting),
            mark(5, Active),
            mark(9, Disabled),
            mark(0, Pending),
            InlineMark {
                line: 0,
                ..mark(1, Active)
            },
        ]);
        view.render(doc, &mut ed, 600., 200., true, true, false);
        let y = TOP + 12.;
        let lines = view.lines.get_untracked();
        assert_eq!(
            lines[0].inline_points,
            [(10, mark(6, Waiting)), (15, mark(8, Candidate))]
        );
        assert_eq!(lines[0].hints.len(), 1);
        assert_eq!(lines[0].hints[0].label, "arg");
        assert_eq!(inlay_at(doc, &ed, x(9), y), Some((8, 2)));
        assert_eq!(view.inline_point_at(x(9), y), None);
        assert_eq!(view.inline_point_at(x(10), y), Some(mark(6, Waiting)));
        assert_eq!(view.inline_point_at(x(12), y), None);
        assert_eq!(glyph_at(doc, &ed, x(11), y), None);
        assert_eq!(glyph_at(doc, &ed, x(12), y).unwrap().0, byte);
        assert_eq!(hit(doc, &ed, x(11), y), byte);
        assert_eq!(view.caret(), Some((x(12), TOP)));
        assert_eq!(view.inline_point_at(x(16), y), Some(mark(8, Candidate)));
        assert_eq!(view.inline_point_at(x(16), f64::NAN), None);
        ed.left = 11;
        view.render(doc, &mut ed, 600., 200., false, true, false);
        assert_eq!(view.inline_point_at(x(0), y), None);
        assert_eq!(view.inline_point_at(x(4), y), Some(mark(8, Candidate)));
        ed.left = 0;
        ed.set_inlays(doc, None);
        view.render(doc, &mut ed, 600., 200., true, true, false);
        assert_eq!(view.inline_point_at(x(7), y), Some(mark(6, Waiting)));
        assert_eq!(view.caret(), Some((x(9), TOP)));
    }

    #[test]
    fn marks_wrap_with_source_but_stay_off_lenses_and_out_of_other_panes() {
        let app = glory::App::memory();
        let first = Viewport::new(app.scope());
        let other = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "abcdefghij".into());
        let doc = &mut tabs.docs[0];
        let mut narrow = Editor::default();
        let mut wide = Editor::default();
        let width = x(10) + 12.5;
        narrow.set_wrap(doc, Some(10));
        narrow.set_lens_lines(doc, Some(Arc::new(vec![0])));
        narrow.set_head(8, false);
        first.set_inline_points(vec![mark(9, Active)]);
        first.render(doc, &mut narrow, width, 200., true, true, false);
        other.set_inline_points(vec![mark(9, Disabled)]);
        other.render(doc, &mut wide, 600., 200., false, false, false);
        let y = TOP + LINE * 0.5;
        assert_eq!(first.inline_point_at(x(1), y), None);
        assert_eq!(first.inline_point_at(x(8), y + LINE), None);
        assert_eq!(
            first.painted_inline_point(1, 9),
            Some((x(1), y + 2. * LINE))
        );
        assert_eq!(
            first.inline_point_at(x(1), y + 2. * LINE),
            Some(mark(9, Active))
        );
        assert_eq!(first.caret(), Some((x(2), TOP + 2. * LINE)));
        assert_eq!(other.inline_point_at(x(9), y), Some(mark(9, Disabled)));
        let layout = narrow.layout_key();
        first.set_inline_points(vec![mark(9, Pending)]);
        first.render(doc, &mut narrow, width, 200., true, true, false);
        assert_eq!(narrow.layout_key(), layout);
        assert_eq!(
            first.inline_point_at(x(1), y + 2. * LINE),
            Some(mark(9, Pending))
        );
        first.set_inline_points(Vec::new());
        first.render(doc, &mut narrow, width, 200., true, true, false);
        assert_eq!(first.painted_inline_point(1, 9), None);
        assert_eq!(narrow.row_count(doc), 2);
        assert!(wide.has_inline_slot(doc, 8));
        wide.insert(doc, "中");
        assert!(!wide.has_inline_slot(doc, 8));
        other.render(doc, &mut wide, 600., 200., false, false, false);
        assert!(wide.has_inline_slot(doc, 10));
        assert_eq!(other.inline_point_at(x(10), y), Some(mark(9, Disabled)));
        other.clear();
        assert_eq!(other.inline_point_at(x(10), y), None);
    }

    #[test]
    fn native_candidate_follows_clipped_hint_without_stealing_its_last_piece() {
        let app = glory::App::memory();
        let view = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "abcdefghij".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_wrap(doc, Some(10));
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![Inlay {
                byte: 8,
                label: "parameter".into(),
                tooltip: String::new(),
                kind: 2,
                pieces: vec![InlayPiece {
                    id: 3,
                    part: 0,
                    start: 0,
                    end: 9,
                    link: true,
                }],
            }])),
        );
        view.set_inline_points(vec![mark(9, Candidate)]);
        view.render(doc, &mut ed, x(10) + 12.5, 200., false, false, false);
        let y = TOP + LINE + 12.;
        assert_eq!(inlay_at(doc, &ed, x(3), y), Some((3, 0)));
        assert_eq!(inlay_at(doc, &ed, x(4), y), None);
        assert_eq!(view.inline_point_at(x(5), y), Some(mark(9, Candidate)));
        let row = view.lines.get_untracked().remove(1);
        assert_eq!(row.hints[1].label, "…");
        assert_eq!(row.runs[0].col, 7);
        app.mount(line_widget(row, |_| {})).unwrap();
        let tree = app.tree();
        let row = tree.node(tree.roots()[0]).unwrap();
        assert!(row.children.iter().any(|&child| {
            let node = tree.node(child).unwrap().descriptor.view();
            node.classes.join(" ").contains("dv-candidate")
                && node.style
                    == &at(x(6) - 4., 8.)
                        .width(Length::Px(8.))
                        .height(Length::Px(8.))
        }));
    }

    #[test]
    fn folded_lines_never_leave_clickable_slots_behind() {
        let app = glory::App::memory();
        let view = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "fn f() {\n  work();\n}\nend".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        view.set_inline_points(vec![InlineMark {
            line: 2,
            ..mark(3, Active)
        }]);
        view.render(doc, &mut ed, 620., 200., false, true, false);
        let (px, py) = view.painted_inline_point(2, 3).unwrap();
        assert!(ed.fold_at(doc, 0, "fold"));
        view.render(doc, &mut ed, 620., 200., false, true, false);
        assert_eq!(view.inline_point_at(px, py), None);
        assert_eq!(view.painted_inline_point(2, 3), None);
    }
}
