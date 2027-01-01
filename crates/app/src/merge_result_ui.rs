//! The result buffer retains raw file offsets. Project them onto fixed-pitch
//! cells only for the mounted page, including the final editable blank line.
use super::*;
use glory::render::{Event, EventKind, PlotPointerPhase, Query, QueryValue};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const GUTTER: f64 = 74.;
const CELL: f64 = 14. * 1126. / 2048.; // Consolas advance, as in the code viewport.
const HEIGHT: f64 = 22.;
const TOP: f64 = 6.;
const WINDOW: usize = 4096;

fn x(col: usize) -> f64 {
    GUTTER + CELL * col as f64
}
fn at(left: f64, top: f64) -> Style {
    Style::new()
        .position(Position::Absolute)
        .left(Length::Px(left))
        .top(Length::Px(top))
}
fn width(g: &str) -> usize {
    if g == "\t" { 4 } else { g.width() }
}
fn cells(text: &str) -> usize {
    text.graphemes(true).map(width).sum()
}

// Ranges are ordered, disjoint byte offsets in the full line. Clip to the
// mounted window and measure in the same cells as hit testing and the IME.
fn inline_columns(
    text: &str,
    offset: usize,
    mut col: usize,
    spans: &[Range<usize>],
) -> Vec<Range<usize>> {
    let mut columns: Vec<Range<usize>> = Vec::new();
    if spans.is_empty() {
        return columns;
    }
    let mut spans = spans.iter().filter(|s| !s.is_empty()).peekable();
    for (i, g) in text.grapheme_indices(true) {
        let byte = offset + i;
        while spans.peek().is_some_and(|s| s.end <= byte) {
            spans.next();
        }
        let Some(span) = spans.peek() else { break };
        let end = col + width(g);
        if span.start < byte + g.len() && col < end {
            if let Some(previous) = columns.last_mut().filter(|s| s.end == col) {
                previous.end = end;
            } else {
                columns.push(col..end);
            }
        }
        col = end;
    }
    columns
}

fn decoration(left: f64, span: Range<usize>) -> impl Widget {
    view()
        .class("merge-inline")
        .style(at(left + CELL * span.start as f64, 0.).width(Length::Px(CELL * span.len() as f64)))
}

pub(super) fn source_row(row: Row) -> impl Widget {
    if row.mark == "merge-spacer" {
        return view().class("merge-spacer");
    }
    let prefix = if row.number == 0 {
        String::new()
    } else {
        format!("{:>4}    ", row.number)
    };
    let mut line = view().class(format!("merge-line {}", row.mark));
    if !row.spans.is_empty() {
        let cols = prefix.len() + cells(&row.text);
        line = line.style(Style::new().width(Length::Px(28. + CELL * cols as f64)));
        for span in inline_columns(&row.text, 0, prefix.len(), &row.spans) {
            line = line.fill(decoration(14., span));
        }
    }
    line.fill(
        text()
            .class("merge-source-text")
            .content(prefix + &row.text.replace('\t', "    ")),
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct ResultRow {
    epoch: u64,
    number: usize,
    start: usize,
    offset: usize,
    text: String,
    prefix: bool,
    suffix: bool,
    style: &'static str,
    caret: Option<usize>,
    selection: Option<Range<usize>>,
    changes: Vec<Range<usize>>,
    badge: Option<blocks::Badge>,
}

impl ResultRow {
    fn new(
        epoch: u64,
        number: usize,
        start: usize,
        raw: &str,
        cursor: Option<Cursor>,
        style: &'static str,
    ) -> Self {
        let end = start + raw.len();
        let head = cursor.map(|c| c.head).filter(|h| (start..=end).contains(h));
        // On a very long line keep the caret in the window. Never slice a
        // grapheme or treat either continuation ellipsis as editable text.
        let mut first = 0;
        let mut last = raw.len();
        if raw.len() > WINDOW {
            let point = head.unwrap_or(start) - start;
            let wanted = point.saturating_sub(WINDOW / 2).min(raw.len() - WINDOW);
            if wanted != 0 {
                first = raw
                    .grapheme_indices(true)
                    .take_while(|(i, _)| *i <= wanted)
                    .last()
                    .map_or(0, |(i, _)| i);
            }
            last = raw[first..]
                .grapheme_indices(true)
                .find(|(i, _)| *i >= WINDOW && first + *i >= point)
                .map_or(raw.len(), |(i, _)| first + i);
        }
        let text = &raw[first..last];
        let base = start + first;
        let prefix = first > 0;
        let column = |byte: usize| {
            let n = byte.saturating_sub(base).min(text.len());
            usize::from(prefix) + cells(&text[..text.floor_char_boundary(n)])
        };
        let selection = cursor.and_then(|c| {
            let (a, b) = (c.anchor.min(c.head), c.anchor.max(c.head));
            if a == b || a > base + text.len() || b <= base {
                return None;
            }
            // A selected line break occupies one visual cell, even for CRLF.
            let range = column(a)..column(b) + usize::from(last == raw.len() && b > end);
            (!range.is_empty()).then_some(range)
        });
        Self {
            epoch,
            number,
            start: base,
            offset: first,
            text: text.to_owned(),
            prefix,
            suffix: last < raw.len(),
            style,
            caret: head.map(column),
            selection,
            changes: Vec::new(),
            badge: None,
        }
    }

    fn hit(&self, local_x: f64) -> usize {
        let mut left = x(usize::from(self.prefix));
        if local_x <= left {
            return self.start;
        }
        for (i, g) in self.text.grapheme_indices(true) {
            let span = CELL * width(g) as f64;
            if local_x < left + span / 2. {
                return self.start + i;
            }
            left += span;
        }
        self.start + self.text.len()
    }

    fn badge_width(&self) -> f64 {
        (57. - (self.number.ilog10() + 1) as f64 * 7.).clamp(9., 32.)
    }

    fn widget(self) -> impl Widget {
        if self.number == 0 {
            return view().class("merge-spacer");
        }
        let size = usize::from(self.prefix) + cells(&self.text) + usize::from(self.suffix);
        let mut row = view()
            .class(format!("merge-result-row {}", self.style))
            .name(format!("Result line {}", self.number))
            .style(Style::new().width(Length::Px(x(size + 3))))
            .fill(
                text()
                    .class("merge-result-number")
                    .selectable(false)
                    .content(self.number.to_string()),
            );
        if let Some(badge) = self.badge {
            let n = badge.index + 1;
            let width = self.badge_width();
            let mut label = format!("#{n}");
            if 6.5 * label.len() as f64 > width {
                label = "◆".into();
            }
            row = row.fill(
                text()
                    .class(if badge.active {
                        "merge-badge active"
                    } else if badge.resolved {
                        "merge-badge resolved"
                    } else {
                        "merge-badge pending"
                    })
                    .selectable(false)
                    .style(at(0., 1.).width(Length::Px(width)))
                    .content(label),
            );
        }
        for span in &self.changes {
            row = row.fill(decoration(GUTTER, span.clone()));
        }
        if let Some(range) = &self.selection {
            row = row.fill(
                view()
                    .class("merge-selection")
                    .name(format!("Result selection {}", self.number))
                    .style(at(x(range.start), 0.).width(Length::Px(x(range.end) - x(range.start)))),
            );
        }
        let mut value = self.text.replace('\t', "    ");
        if self.prefix {
            value.insert(0, '…');
        }
        if self.suffix {
            value.push('…');
        }
        // Re-anchor runs after non-ASCII cells to bound fallback font drift.
        let mut first = 0;
        let mut col = 0;
        let mut run_col = 0;
        let gap = if value.len() < 512 { 6 } else { 24 };
        for (i, g) in value.grapheme_indices(true) {
            col += width(g);
            let boundary = self.caret == Some(col)
                || self.changes.iter().any(|s| s.start == col || s.end == col)
                || self
                    .selection
                    .as_ref()
                    .is_some_and(|s| s.start == col || s.end == col);
            if boundary || (!g.is_ascii() && col - run_col >= gap) || i + g.len() == value.len() {
                let end = i + g.len();
                row = row.fill(
                    text()
                        .class("merge-result-text")
                        .selectable(false)
                        .style(at(x(run_col), 0.))
                        .content(value[first..end].to_owned()),
                );
                first = end;
                run_col = col;
            }
        }
        if let Some(col) = self.caret {
            row = row.fill(
                view()
                    .class("merge-caret")
                    .name("Merge result caret")
                    .style(at(x(col), 1.)),
            );
        }
        row
    }
}

#[derive(Clone, Copy)]
pub(in crate::ui) struct ResultPane {
    scope: Cage<Scope>,
    pub(in crate::ui) shift: Cage<bool>,
    pub(super) editing: Cage<bool>,
    pub(super) note: Cage<String>,
    rows: Cage<Vec<ResultRow>>,
    ime_style: Cage<Style>,
}

impl ResultPane {
    pub(in crate::ui) fn new(s: &Scope) -> Self {
        Self {
            scope: s.cage(s.clone()),
            shift: s.cage(false),
            editing: s.cage(false),
            note: s.cage(String::new()),
            rows: s.cage(vec![]),
            ime_style: s.cage(at(GUTTER, TOP)),
        }
    }
    pub(in crate::ui) fn clear(self) {
        set(self.rows, vec![]);
        set(self.note, String::new());
        set(self.editing, false);
        set(self.ime_style, at(GUTTER, TOP));
    }
    // Only the scroll viewport observes pointers. A listener on a clipped row
    // could capture a toolbar press before Glory dispatches the button click.
    fn pointer(self, node: Node, send: impl Fn(Action) + Clone + 'static) -> impl Fn(Event) {
        move |event| {
            let Event::PlotPointer { pointer, .. } = event else {
                return;
            };
            if pointer.phase != PlotPointerPhase::Down {
                return;
            }
            let Some(viewport) = node.get_untracked() else {
                return;
            };
            let Some(epoch) = self
                .rows
                .with_untracked(|rows| rows.first().map(|r| r.epoch))
            else {
                return;
            };
            let extend = self.shift.get_untracked();
            let send = send.clone();
            let _ =
                self.scope
                    .get_untracked()
                    .request(Query::ScrollMetrics(viewport), move |value| {
                        let Ok(QueryValue::ScrollMetrics(m)) = value else {
                            return;
                        };
                        let y = m.y + pointer.y - TOP;
                        if node.get_untracked() != Some(viewport)
                            || y < 0.
                            || !(0. ..m.viewport_width).contains(&pointer.x)
                            || !(0. ..m.viewport_height).contains(&pointer.y)
                        {
                            return;
                        }
                        let index = (y / HEIGHT) as usize;
                        self.rows.with_untracked(|rows| {
                            if let Some(row) = rows
                                .get(index)
                                .filter(|r| r.epoch == epoch && r.number != 0)
                            {
                                let x = m.x + pointer.x;
                                if let Some(badge) = row.badge
                                    && x < row.badge_width()
                                    && !extend
                                {
                                    send(Action::MergeBlock(epoch, badge.index, "mergeFocusBlock"));
                                } else {
                                    send(Action::MergePoint(epoch, row.hit(x), extend));
                                }
                            }
                        });
                    });
        }
    }
    pub(super) fn body(
        self,
        node: Node,
        ime: Node,
        send: impl Fn(Action) + Clone + 'static,
        on_scroll: impl Fn(Event) + 'static,
    ) -> impl Widget {
        view()
            .class("merge-code merge-result-code")
            .node_ref(node)
            .on(EventKind::PlotPointer, self.pointer(node, send))
            .on(EventKind::Scroll, on_scroll)
            .fill((
                each(self.rows).key(Clone::clone).seed(ResultRow::widget),
                input()
                    .class("ime")
                    .name("Merge result input")
                    .node_ref(ime)
                    .style(self.ime_style),
            ))
    }

    pub(in crate::ui) fn snapshot(self, node: Node, bus: &Bus) -> impl Widget {
        let sender = bus.clone();
        view()
            .class("merge-code merge-result-code")
            .focus(glory::render::FocusMode::Programmatic)
            .name("Read-only document")
            .node_ref(node)
            .on(
                EventKind::PlotPointer,
                self.pointer(node, move |action| sender.send(action)),
            )
            .fill(each(self.rows).key(Clone::clone).seed(ResultRow::widget))
    }

    pub(in crate::ui) fn load(
        self,
        epoch: u64,
        data: &ResultBuffer,
        mark: Range<usize>,
        page: &mut usize,
        cursor: Option<Cursor>,
        style: &'static str,
    ) -> usize {
        let note = if let Some(c) = cursor {
            let line = data.line(c.head);
            *page = (line - 1) / MERGE_PAGE;
            let col = data.text()[data.line_start(line)..c.head].chars().count() + 1;
            format!("Ln {line}, Col {col}   ·   Editing")
        } else {
            "Preview   ·   Apply before saving".to_owned()
        };
        let pages = data.lines().len().div_ceil(MERGE_PAGE).max(1);
        *page = (*page).min(pages - 1);
        let rows: Vec<_> = data
            .lines()
            .enumerate()
            .skip(*page * MERGE_PAGE)
            .take(MERGE_PAGE)
            .map(|(i, (start, raw))| {
                let current = mark.contains(&(i + 1)) || (mark.is_empty() && mark.start == i + 1);
                ResultRow::new(
                    epoch,
                    i + 1,
                    start,
                    raw,
                    cursor,
                    if current { style } else { "" },
                )
            })
            .collect();
        let (left, top) = caret(&rows).unwrap_or((GUTTER, TOP));
        set(self.ime_style, at(left, top));
        set(self.editing, cursor.is_some());
        set(self.note, note);
        set(self.rows, rows);
        pages
    }

    // Called after load. Every document line keeps its raw byte position,
    // including genuine empty lines. A display-only gap has no line number.
    pub(super) fn arrange(self, slots: &[Slot]) {
        if slots
            .iter()
            .all(|s| s.row.is_some() && s.spans.is_empty() && s.badge.is_none())
        {
            return;
        }
        let rows = self.rows.with_untracked(|page| {
            let epoch = page.first()?.epoch;
            if !slots.iter().filter_map(|slot| slot.row).eq(0..page.len()) {
                return None;
            }
            let mut rows = Vec::with_capacity(slots.len());
            for (index, slot) in slots.iter().enumerate() {
                if let Some(i) = slot.row {
                    let mut row = page[i].clone();
                    row.badge = slot.badge;
                    row.changes =
                        inline_columns(&row.text, row.offset, usize::from(row.prefix), &slot.spans);
                    rows.push(row);
                } else {
                    // The slot index makes adjacent gaps distinct keyed widgets.
                    rows.push(ResultRow::new(epoch, 0, index, "", None, ""));
                }
            }
            Some(rows)
        });
        if let Some(rows) = rows {
            let (left, top) = caret(&rows).unwrap_or((GUTTER, TOP));
            set(self.ime_style, at(left, top));
            set(self.rows, rows);
        }
    }

    pub(in crate::ui) fn reveal(
        self,
        scope: &Scope,
        epoch: Cage<u64>,
        result: Node,
        after: impl FnOnce(f64) + 'static,
    ) -> bool {
        let Some((left, top)) = self.rows.with_untracked(|rows| caret(rows)) else {
            return false;
        };
        if let Some(node) = result.get_untracked() {
            let generation = epoch.get_untracked();
            let target = scope.clone();
            let _ = scope.request(Query::ScrollMetrics(node), move |value| {
                let Ok(QueryValue::ScrollMetrics(m)) = value else {
                    return;
                };
                if generation != epoch.get_untracked() || result.get_untracked() != Some(node) {
                    return;
                }
                // A shorter replacement can leave the old native offset
                // beyond the last row even when the caret is still in view.
                let x = reveal_axis(m.x, m.viewport_width, left, 2.)
                    .min((m.content_width - m.viewport_width).max(0.));
                let y = reveal_axis(m.y, m.viewport_height, top, HEIGHT)
                    .min((m.content_height - m.viewport_height).max(0.));
                if (x, y) != (m.x, m.y) {
                    let _ = target.action(glory::render::Action::ScrollTo { node, x, y });
                }
                after(y);
            });
        }
        true
    }
}

fn caret(rows: &[ResultRow]) -> Option<(f64, f64)> {
    rows.iter()
        .enumerate()
        .find_map(|(i, row)| row.caret.map(|col| (x(col), TOP + HEIGHT * i as f64)))
}

fn reveal_axis(offset: f64, extent: f64, start: f64, size: f64) -> f64 {
    let margin = 8_f64.min(((extent - size) / 2.).max(0.));
    if start < offset + margin {
        (start - margin).max(0.)
    } else if start + size + margin > offset + extent {
        start + size + margin - extent
    } else {
        offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::apace::shell::WindowApp;
    use glory::render::{PlotPointer, PlotPointerDevice, Rect};

    #[test]
    fn raw_offsets_preserve_bom_mixed_endings_and_trailing_line() {
        let source = ResultBuffer::new("\u{feff}a\r\n\r中\n".into());
        assert_eq!(
            source.lines().collect::<Vec<_>>(),
            [(3, "a"), (6, ""), (7, "中"), (11, "")]
        );
        assert_eq!(
            ResultBuffer::new(String::new()).lines().collect::<Vec<_>>(),
            [(0, "")]
        );
        let cursor = Some(Cursor {
            anchor: 11,
            head: 3,
        });
        let rows = source
            .lines()
            .enumerate()
            .map(|(i, (start, line))| ResultRow::new(12, i + 1, start, line, cursor, ""))
            .collect::<Vec<_>>();
        assert_eq!(rows[0].caret, Some(0));
        assert_eq!(rows[0].selection, Some(0..2));
        assert_eq!(rows[1].selection, Some(0..1));
        assert_eq!(rows[2].selection, Some(0..3));
        assert_eq!(rows[3].selection, None);
        assert_eq!(rows[0].hit(0.), 3);
        assert_eq!(rows[0].hit(x(80)), 4);
        assert_eq!(rows[3].hit(x(1)), 11);
    }

    #[test]
    fn pointer_targets_whole_graphemes_and_never_counts_tab_padding_as_bytes() {
        let source = "\t中e\u{301}👩‍💻";
        let row = ResultRow::new(1, 1, 3, source, None, "");
        assert_eq!(row.hit(x(1)), 3);
        assert_eq!(row.hit(x(3)), 4);
        assert_eq!(row.hit(x(5)), 7);
        assert_eq!(row.hit(x(7)), 10);
        assert_eq!(row.hit(x(9)), 3 + source.len());
        let text = "中".repeat(WINDOW * 2);
        let end = text.len();
        let row = ResultRow::new(
            2,
            1,
            0,
            &text,
            Some(Cursor {
                anchor: 0,
                head: end,
            }),
            "manual",
        );
        assert!(row.prefix && !row.suffix);
        assert_eq!(row.hit(x(row.caret.unwrap())), end);
        assert_eq!(row.selection, Some(1..row.caret.unwrap()));
    }

    #[test]
    fn inline_changes_use_raw_bytes_but_cover_tab_and_grapheme_cells() {
        let raw = "\t中e\u{301}👩‍💻";
        let row = Row::new(12345, raw, "");
        assert_eq!(row.text, raw);
        // The source gutter grows by one cell when the line number has five digits.
        assert_eq!(
            inline_columns(&row.text, 0, 9, &[0..1, 4..7]),
            [9..13, 15..16]
        );
        assert_eq!(
            inline_columns(raw, 0, 0, &[1..4, 7..raw.len()]),
            [4..6, 7..9]
        );
        let raw = "a".repeat(2 * WINDOW);
        let end = raw.len();
        let row = ResultRow::new(
            2,
            4,
            37,
            &raw,
            Some(Cursor {
                anchor: 37,
                head: 37 + end,
            }),
            "",
        );
        assert!(row.prefix);
        assert_eq!(row.offset, WINDOW);
        let spans = [0..2, WINDOW - 1..WINDOW + 1, end - 2..end];
        assert_eq!(
            inline_columns(&row.text, row.offset, 1, &spans),
            [1..2, WINDOW - 1..WINDOW + 1]
        );
    }

    #[test]
    fn arranging_keeps_real_blank_lines_and_ignores_stale_indices() {
        let app = glory::App::memory();
        let pane = ResultPane::new(app.scope());
        let data = ResultBuffer::new("\u{feff}x\r\n".into());
        let cursor = Cursor { anchor: 3, head: 6 };
        pane.load(55, &data, 1..2, &mut 0, Some(cursor), "");
        let initial = pane.rows.get_untracked();
        let mut slots = [
            Slot::default(),
            Slot::default(),
            Slot::default(),
            Slot::default(),
        ];
        slots[0].row = Some(0);
        slots[0].spans.push(0..1);
        slots[3].row = Some(2);
        pane.arrange(&slots);
        assert_eq!(pane.rows.get_untracked(), initial);
        slots[3].row = Some(1);
        pane.arrange(&slots);
        let rows = pane.rows.get_untracked();
        assert_eq!(rows[0].changes, slots[0].spans);
        assert_eq!(rows[0].selection, Some(0..2));
        assert_eq!(rows[1].number, 0);
        assert_eq!(rows[2].number, 0);
        assert_ne!(rows[1], rows[2]);
        assert_eq!(rows[3], initial[1]);
        assert_eq!(caret(&rows), Some((x(0), TOP + 3. * HEIGHT)));
        pane.load(56, &data, 1..2, &mut 0, Some(cursor), "");
        let fresh = pane.rows.get_untracked();
        assert_eq!(fresh.len(), 2);
        assert!(fresh[0].changes.is_empty());
    }

    #[test]
    fn result_page_follows_the_caret_and_manual_does_not_imply_resolved() {
        let app = glory::App::memory();
        let ui = MergeUi::new(app.scope());
        let mut page = 0;
        let text = "line\r\n".repeat(MERGE_PAGE);
        let cursor = Cursor {
            anchor: 0,
            head: text.len(),
        };
        let buffer = ResultBuffer::new(text.clone());
        ui.preview(&buffer, 101..102, &mut page, Some(cursor), true, false);
        assert_eq!(page, 1);
        assert_eq!(ui.resolution.get_untracked(), "Manual · unresolved");
        let row = ui.result.rows.get_untracked().remove(0);
        assert_eq!(row.style, "unresolved");
        assert_eq!(row.caret, Some(0));
        assert_eq!(row.start, text.len());
        ui.preview(&buffer, 101..102, &mut page, None, true, true);
        assert_eq!(ui.resolution.get_untracked(), "Manual");
        assert!(!ui.result.editing.get_untracked());
        assert_eq!(ui.result.rows.get_untracked()[0].style, "manual");
        ui.clear(12);
        assert!(ui.result.rows.get_untracked().is_empty());
    }

    fn named(app: &glory::App, name: &str) -> NodeId {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return id;
            }
            stack.extend_from_slice(&node.children);
        }
        panic!("missing {name}")
    }

    #[test]
    fn native_click_extends_selection_and_scroll_reveals_the_result_cursor() {
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(760, 480, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/merge.css")
        ));
        let app = win.app();
        let ui = MergeUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        let mut page = 0;
        let data = format!(
            "\u{feff}中\tZ\r\n{}{}",
            "next\n".repeat(50),
            "x".repeat(180)
        );
        let buffer = ResultBuffer::new(data.clone());
        set(ui.epoch, 17);
        ui.preview(&buffer, 1..2, &mut page, None, false, false);
        let mut slots = (0..buffer.lines().len())
            .map(|i| Slot {
                row: Some(i),
                spans: vec![],
                badge: None,
            })
            .collect::<Vec<_>>();
        slots[0].spans = vec![0..3, 4..5];
        slots[0].badge = Some(blocks::Badge {
            index: 4,
            active: false,
            resolved: false,
        });
        slots.last_mut().unwrap().spans.push(174..179);
        slots.insert(0, Slot::default());
        slots.insert(0, Slot::default());
        ui.result.arrange(&slots);
        win.mount(
            view()
                .class("workbench merging")
                .fill(view().class("merge-output").fill(ui.result.body(
                    ui.result_node,
                    ui.ime,
                    move |action| calls.revise(|v| v.push(action)),
                    |_| {},
                ))),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |node| -> Rect {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(node), move |reply| {
                    if let Ok(QueryValue::Bounds(r)) = reply {
                        let _ = tx.send(r);
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        settle();
        let click = |x, y| {
            let from = ui.result_node.get_untracked().unwrap();
            app.dispatch(
                from,
                Event::PlotPointer {
                    from,
                    pointer: PlotPointer {
                        pointer_id: 1,
                        device: PlotPointerDevice::Mouse,
                        phase: PlotPointerPhase::Down,
                        x,
                        y,
                        viewport: Rect {
                            x: 0.,
                            y: 0.,
                            width: 760.,
                            height: 480.,
                        },
                    },
                },
            )
            .unwrap()
        };
        let top = bounds(ui.result_node.get_untracked().unwrap()).y;
        let first = bounds(named(app, "Result line 1"));
        assert!((first.y - top - TOP - 2. * HEIGHT).abs() < 1.);
        assert!((first.height - HEIGHT).abs() < 1.);
        click(x(2), TOP + 10.);
        click(x(2), TOP + HEIGHT + 10.);
        click(9., TOP + HEIGHT * 2. + 10.);
        click(x(2), TOP + HEIGHT * 2. + 10.);
        ui.shift(true);
        click(x(6), TOP + HEIGHT * 2. + 10.);
        settle();
        assert!(
            calls.get_untracked()
                == [
                    Action::MergeBlock(17, 4, "mergeFocusBlock"),
                    Action::MergePoint(17, 6, false),
                    Action::MergePoint(17, 7, true)
                ]
        );
        let cursor = Cursor {
            anchor: data.len() - 4,
            head: data.len(),
        };
        set(ui.epoch, 18);
        ui.preview(&buffer, 52..53, &mut page, Some(cursor), true, true);
        ui.result.arrange(&slots);
        ui.scroll(app.scope(), None);
        settle();
        let pane = bounds(ui.result_node.get_untracked().unwrap());
        let caret = bounds(named(app, "Merge result caret"));
        let selection = bounds(named(app, "Result selection 52"));
        let ime = bounds(ui.ime.get_untracked().unwrap());
        assert!(caret.width >= 1. && caret.height >= 18.);
        assert!(
            caret.x >= pane.x && caret.x + caret.width <= pane.x + pane.width + 1.,
            "{pane:?} {caret:?}"
        );
        assert!(
            caret.y >= pane.y && caret.y + caret.height <= pane.y + pane.height + 1.,
            "{pane:?} {caret:?}"
        );
        assert!(
            (selection.width - 4. * CELL).abs() < 1.
                && (selection.x + selection.width - caret.x).abs() < 1.
        );
        assert!((ime.x - caret.x).abs() < 1. && (ime.y - caret.y).abs() <= 2.);
        // An obscured row must not steal clicks from the header after scrolling.
        click(x(2), -16.);
        click(caret.x - pane.x - 2. * CELL, caret.y - pane.y + 8.);
        settle();
        assert_eq!(calls.get_untracked().len(), 4);
        assert!(matches!(
            calls.get_untracked().last(),
            Some(Action::MergePoint(18, at, true)) if *at == data.len() - 2
        ));
    }
}
