//! Document links use the same projected cells for painting and hit testing.
//! A run is always part of a single link, never an inlay or wrap indent.
use super::{CELL, Document, Editor, GUTTER, LINE, LinkList, SymbolMark, TOP, Viewport, at, x};
use devet_config::theme::Rgba;
use devet_editor::links::{self, Link};
use glory::prelude::*;
use std::{ops::Range, sync::Arc};

#[derive(Clone, Copy, PartialEq, Eq)]
struct Projection {
    document: (u64, u64),
    layout: (usize, u64),
    origin: (usize, usize),
}

impl Projection {
    fn new(doc: &Document, ed: &Editor) -> Self {
        Self {
            document: (doc.id, doc.revision),
            layout: ed.layout_key(),
            origin: (ed.top, ed.left),
        }
    }
}

#[derive(Clone)]
pub(super) struct Links {
    list: LinkList,
    active: Option<usize>,
    painted: Option<Projection>,
}

impl Viewport {
    pub(crate) fn definition_link(self, mark: Option<SymbolMark>) {
        crate::ui::set(self.definition, mark);
    }

    #[cfg(test)]
    pub(crate) fn painted_definition(self) -> Vec<(usize, usize, usize)> {
        self.lines.with_untracked(|lines| {
            lines
                .iter()
                .flat_map(|line| {
                    line.links
                        .iter()
                        .filter(|link| link.definition)
                        .map(move |link| (line.number, link.cells.start, link.cells.end))
                })
                .collect()
        })
    }

    pub(crate) fn links(self, list: Option<LinkList>, active: Option<usize>) {
        let Some(list) = list.filter(|list| !list.is_empty()) else {
            if self.links.with_untracked(Option::is_some) {
                self.links.revise(|state| *state = None);
            }
            return;
        };
        let active = active.filter(|&i| i < list.len());
        let painted = self.links.with_untracked(|state| {
            state
                .as_ref()
                .filter(|s| Arc::ptr_eq(&s.list, &list))
                .map(|s| (s.active, s.painted))
        });
        if painted.is_some_and(|(old, _)| old == active) {
            return;
        }
        self.links.revise(|state| {
            *state = Some(Links {
                list,
                active,
                painted: painted.and_then(|(_, p)| p),
            })
        });
    }

    pub(super) fn prepare_links(self, doc: &Document, ed: &Editor) -> Option<Links> {
        let links = self.links.get_untracked()?;
        let projection = Projection::new(doc, ed);
        if links
            .painted
            .is_some_and(|p| p.document != projection.document)
        {
            self.links(None, None);
            return None;
        }
        if links.painted != Some(projection) {
            self.links.revise(|state| {
                if let Some(s) = state {
                    s.painted = Some(projection);
                }
            });
        }
        Some(links)
    }

    pub(crate) fn link_at(self, doc: &Document, ed: &Editor, px: f64, py: f64) -> Option<usize> {
        if !px.is_finite() || !py.is_finite() || px < GUTTER || py < TOP {
            return None;
        }
        let row = ((py - TOP) / LINE) as usize;
        let cell = ((px - GUTTER) / CELL) as usize;
        self.links.with_untracked(|state| {
            let links = state.as_ref()?;
            if links.painted != Some(Projection::new(doc, ed)) {
                return None;
            }
            let byte = self.lines.with_untracked(|lines| {
                let runs = &lines.get(row)?.links;
                let run = runs.get(runs.partition_point(|r| r.cells.end <= cell))?;
                (!run.definition && run.cells.contains(&cell)).then_some(run.byte)
            })?;
            links::at(&links.list, byte, false)
        })
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct Underline {
    cells: Range<usize>,
    // The first fully visible glyph identifies this entire contiguous run.
    // Retaining it avoids re-scanning the source on every pointer movement.
    byte: usize,
    active: bool,
    definition: bool,
    ink: Option<Rgba>,
}

impl Underline {
    pub(super) fn widget(self) -> impl Widget {
        let mut style =
            at(x(self.cells.start), 0.).width(Length::Px(x(self.cells.end) - x(self.cells.start)));
        if let Some([r, g, b, a]) = self.ink {
            style = style.border_color(Color(r, g, b, a));
        }
        view()
            .class(if self.definition {
                "dv-link-line dv-link-active dv-definition"
            } else if self.active {
                "dv-link-line dv-link-active"
            } else {
                "dv-link-line"
            })
            .style(style)
    }
}

pub(super) struct Cursor<'a> {
    links: &'a [Link],
    index: usize,
    active: Option<usize>,
    definition: Option<&'a Range<usize>>,
    ink: Option<Rgba>,
}

impl<'a> Cursor<'a> {
    pub(super) fn row(
        links: Option<&'a Links>,
        definition: Option<&'a SymbolMark>,
        start: usize,
        ink: Option<Rgba>,
    ) -> Option<Self> {
        let definition = definition.map(|m| &m.bytes).filter(|r| r.end > start);
        if links.is_none() && definition.is_none() {
            return None;
        }
        let list = links.map_or(&[][..], |l| l.list.as_slice());
        Some(Self {
            links: list,
            index: list.partition_point(|l| l.span.end <= start),
            active: links.and_then(|l| l.active),
            definition,
            ink,
        })
    }

    /// Called in byte order once per visible source grapheme. Leave a gap
    /// around inlays and split adjacent links even if both have the same style.
    pub(super) fn paint(
        &mut self,
        bytes: Range<usize>,
        cells: Range<usize>,
        runs: &mut Vec<Underline>,
    ) -> bool {
        while self
            .links
            .get(self.index)
            .is_some_and(|l| bytes.start >= l.span.end)
        {
            self.index += 1;
        }
        // An explicit document link owns its entire source span, even
        // when it isn't active. Definition runs never become link_at hits.
        let (span, definition, active) = if let Some(link) = self.links.get(self.index)
            && bytes.end > link.span.start
        {
            (&link.span, false, self.active == Some(self.index))
        } else if let Some(span) = self.definition {
            (span, true, true)
        } else {
            return false;
        };
        if bytes.start < span.start || bytes.end > span.end {
            return false;
        }
        if let Some(last) = runs.last_mut()
            && last.definition == definition
            && last.cells.end == cells.start
            && last.byte >= span.start
        {
            last.cells.end = cells.end;
        } else {
            runs.push(Underline {
                cells,
                byte: bytes.start,
                active,
                definition,
                ink: if active { self.ink } else { None },
            });
        }
        active
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{language::Diagnostic, model::Tabs};
    use devet_editor::kernel::Inlay;

    fn list(spans: impl IntoIterator<Item = Range<usize>>) -> LinkList {
        Arc::new(
            spans
                .into_iter()
                .map(|span| Link {
                    span,
                    target: None,
                    tooltip: None,
                    provider: Some(0),
                })
                .collect(),
        )
    }

    #[test]
    fn definitions_do_not_steal_document_links_or_cross_injected_labels() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("unicode.txt".into(), "A界e\u{301} z!".into());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![Inlay {
                byte: 4,
                label: "X".into(),
                kind: 1,
                tooltip: String::new(),
                pieces: Vec::new(),
            }])),
        );
        v.definition_link(Some(SymbolMark {
            doc: doc.id,
            revision: doc.revision,
            bytes: 0..9,
        }));
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert_eq!(v.painted_definition(), [(1, 0, 3), (1, 4, 7)]);
        v.links(Some(list([1..4, 8..9])), None);
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert_eq!(v.painted_definition(), [(1, 0, 1), (1, 4, 6)]);
        for (cell, hit) in [None, Some(0), Some(0), None, None, None, Some(1), None]
            .into_iter()
            .enumerate()
        {
            assert_eq!(v.link_at(doc, &ed, x(cell) + CELL / 2., TOP), hit);
        }
        v.definition_link(None);
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert!(v.painted_definition().is_empty());
        assert_eq!(v.link_at(doc, &ed, x(6), TOP), Some(1));
    }

    #[test]
    fn definitions_follow_wrap_segments_and_validate_document_id_and_revision() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("wrap.txt".into(), "abcdefghijkl\nother".into());
        tabs.open("second.txt".into(), "abcdefghijkl\nother".into());
        let doc = &tabs.docs[0];
        let mut ed = Editor::default();
        ed.set_wrap(doc, Some(10));
        let mark = SymbolMark {
            doc: doc.id,
            revision: doc.revision,
            bytes: 8..12,
        };
        v.definition_link(Some(mark.clone()));
        v.render(doc, &mut ed, x(10) + 12.5, 240., false, true, false);
        assert_eq!(v.painted_definition(), [(1, 8, 10), (1, 0, 2)]);
        ed.set_wrap(doc, None);
        ed.left = 9;
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert_eq!(v.painted_definition(), [(1, 0, 3)]);
        v.render(
            &tabs.docs[1],
            &mut Editor::default(),
            720.,
            240.,
            false,
            true,
            false,
        );
        assert!(v.painted_definition().is_empty());
        let doc = &mut tabs.docs[0];
        ed.insert(doc, "!");
        v.definition_link(Some(mark));
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert!(v.painted_definition().is_empty());
    }

    #[test]
    fn underlines_split_at_inlays_and_adjacent_links_without_erasing_selection_or_markers() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("unicode.txt".into(), "A界e\u{301} z!".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![Inlay {
                byte: 4,
                label: "X".into(),
                kind: 1,
                tooltip: String::new(),
                pieces: Vec::new(),
            }])),
        );
        ed.set_head(9, true);
        let links = list([0..8, 8..9]);
        v.links(Some(links.clone()), Some(0));
        v.mark(&[Diagnostic {
            line: 1,
            column: 1,
            end_line: 1,
            end_column: 6,
            severity: 1,
            message: "test".into(),
            source: "test".into(),
        }]);
        v.render(doc, &mut ed, 720., 240., false, true, false);
        let lines = v.lines.get_untracked();
        let line = &lines[0];
        let runs = line
            .links
            .iter()
            .map(|l| (l.cells.clone(), l.active))
            .collect::<Vec<_>>();
        assert_eq!(runs, [(0..3, true), (4..6, true), (6..7, false)]);
        assert_eq!(line.selection, Some((0, 7)));
        assert_eq!(line.marks, [(0, 6, 1)]);
        assert_eq!(line.runs[0].class, "dv-link-active");
        assert_ne!(line.runs.last().unwrap().class, "dv-link-active");
        for (col, expected) in [
            Some(0),
            Some(0),
            Some(0),
            None,
            Some(0),
            Some(0),
            Some(1),
            None,
            None,
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                v.link_at(doc, &ed, x(col) + CELL * 0.95, TOP),
                expected,
                "column {col}"
            );
        }
        for (px, py) in [
            (x(0) - 1., TOP),
            (x(0), TOP - 1.),
            (x(0), TOP + LINE),
            (f64::NAN, TOP),
            (x(0), f64::INFINITY),
        ] {
            assert_eq!(v.link_at(doc, &ed, px, py), None);
        }
        v.links(Some(links), Some(1));
        assert_eq!(v.link_at(doc, &ed, x(6), TOP), Some(1));
        v.render(doc, &mut ed, x(2) + 12.5, 240., false, true, false);
        assert_eq!(v.link_at(doc, &ed, x(0), TOP), Some(0));
        assert_eq!(v.link_at(doc, &ed, x(1), TOP), None);
        ed.left = 2;
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert_eq!(v.link_at(doc, &ed, x(0), TOP), None);
        assert_eq!(v.link_at(doc, &ed, x(1), TOP), None);
        assert_eq!(v.link_at(doc, &ed, x(2), TOP), Some(0));
    }

    #[test]
    fn split_views_keep_wrap_geometry_and_activity_local_and_reject_stale_hits() {
        let app = glory::App::memory();
        let left = Viewport::new(app.scope());
        let right = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("lines.txt".into(), "abcdefghijkl\nsecond".into());
        let doc = &mut tabs.docs[0];
        let mut narrow = Editor::default();
        let mut wide = Editor::default();
        narrow.set_wrap(doc, Some(10));
        let links = list([8..12, 13..16]);
        left.links(Some(links.clone()), Some(0));
        right.links(Some(links), None);
        left.render(doc, &mut narrow, x(10) + 12.5, 240., false, true, false);
        right.render(doc, &mut wide, 720., 240., false, false, false);
        assert_eq!(left.link_at(doc, &narrow, x(8), TOP), Some(0));
        assert_eq!(left.link_at(doc, &narrow, x(0), TOP + LINE), Some(0));
        assert_eq!(right.link_at(doc, &wide, x(0), TOP + LINE), Some(1));
        assert_eq!(left.link_at(doc, &narrow, x(2), TOP + LINE), None);
        assert_eq!(right.link_at(doc, &wide, x(12), TOP), None);
        assert!(left.lines.get_untracked()[1].links[0].active);
        assert!(!right.lines.get_untracked()[0].links[0].active);
        right.links(Some(list([0..2, 8..11])), None);
        assert_eq!(right.link_at(doc, &wide, x(8), TOP), None);
        right.render(doc, &mut wide, 720., 240., false, false, false);
        assert_eq!(right.link_at(doc, &wide, x(8), TOP), Some(1));
        wide.insert(doc, "X");
        assert_eq!(left.link_at(doc, &narrow, x(8), TOP), None);
        right.render(doc, &mut wide, 720., 240., false, false, false);
        assert!(right.lines.get_untracked()[0].links.is_empty());
    }

    #[test]
    fn only_live_source_under_the_pointer_can_open_a_link() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open(
            "scopes.rs".into(),
            format!(
                "mod m {{\n    fn f() {{\n{}    }}\n}}\ntail",
                "        call();\n".repeat(16)
            ),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_lens_lines(doc, Some(Arc::new(vec![1])));
        v.links(Some(list([0..3, 12..14])), Some(1));
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert_eq!(v.link_at(doc, &ed, x(0), TOP), Some(0));
        assert_eq!(v.link_at(doc, &ed, x(4), TOP + LINE), None);
        assert_eq!(v.link_at(doc, &ed, x(4), TOP + 2. * LINE), Some(1));
        ed.top = 1;
        assert_eq!(v.link_at(doc, &ed, x(0), TOP), None);
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert_eq!(v.pinned(TOP), Some(0));
        assert_eq!(v.link_at(doc, &ed, x(0), TOP), None);
        assert_eq!(v.link_at(doc, &ed, x(4), TOP + LINE), Some(1));
        assert!(ed.fold_at(doc, 0, "fold"));
        v.render(doc, &mut ed, 720., 240., false, true, false);
        assert_eq!(v.link_at(doc, &ed, x(0), TOP), Some(0));
        assert_eq!(v.link_at(doc, &ed, x(4), TOP + LINE), None);
        v.clear();
        assert_eq!(v.link_at(doc, &ed, x(0), TOP), None);
    }
}
