//! A fixed-pitch Glory viewport. The document stays in Rust. Only visible
//! lines enter the widget tree, and identical lines retain their widgets.
use crate::lsp::navigation::Usage;
use crate::{kernel::Editor, language::Diagnostic, model::Document, syntax::Token};
use devet_editor::{brackets::Brackets, kernel::Inlay};
use devet_editor::{outline::Symbol, sticky};
use glory::prelude::*;
use std::sync::Arc;
#[path = "editor_palette.rs"]
mod editor_palette;
use devet_config::theme::Ink;
use editor_palette::{Chrome, Palette, Tint};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;
#[path = "coverage_marks.rs"]
mod coverage_marks;
#[path = "debug_value_ui.rs"]
mod debug_value_ui;
#[path = "hover_ui.rs"]
mod hover_ui;
#[path = "inline_points.rs"]
mod inline_points;
#[path = "lens_ui.rs"]
mod lens_ui;
#[path = "link_ui.rs"]
mod link_ui;
#[path = "minimap.rs"]
mod minimap;
#[path = "occurrences.rs"]
pub(crate) mod occurrences;
pub(crate) use coverage_marks::CoverageMarks;
#[path = "test_marks.rs"]
mod test_marks;
pub(crate) use hover_ui::HoverUi;
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct SignatureLine {
    pub before: String,
    pub active: String,
    pub after: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) enum InlineKind {
    Active,
    Disabled,
    Waiting,
    Pending,
    Candidate,
}

/// A physical source line and UTF-16 column, both one-based.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub(crate) struct InlineMark {
    pub line: usize,
    pub column: usize,
    pub kind: InlineKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SemanticSpan {
    pub start: usize,
    pub end: usize,
    pub style: &'static str,
    pub ink: devet_config::theme::Ink,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SymbolMark {
    pub doc: u64,
    pub revision: u64,
    pub bytes: std::ops::Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChangeSpan {
    pub start: usize,
    pub end: usize,
    pub style: &'static str,
}

pub(crate) const LINE: f64 = 24.;
pub(crate) const TOP: f64 = 8.;
const GUTTER: f64 = 76.;
const BREAK_MARGIN: f64 = 24.;
// 16px Consolas has a 1126/2048 em advance.
const CELL: f64 = 16. * 1126. / 2048.;

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct Run {
    ink: Ink,
    col: usize,
    class: &'static str,
    value: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
struct HintRun {
    col: usize,
    cells: usize,
    kind: u8,
    label: String,
    part: Option<(u64, usize)>,
    link: bool,
    active: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Hash)]
struct Line {
    chrome: Arc<Chrome>,
    inactive_selection: bool,
    pinned: bool,
    lens: Option<lens_ui::LensRow>,
    // Distinct keys for each blank row, including adjacent zones.
    zone: Option<(u64, usize, usize)>,
    hints: Vec<HintRun>,
    inline_points: Vec<(usize, InlineMark)>,
    pairs: Vec<usize>,
    guides: Vec<(usize, bool)>,
    fields: Vec<(usize, usize, bool)>,
    find: Vec<(usize, usize)>,
    search: Vec<(usize, usize)>,
    linked: Vec<(usize, usize)>,
    symbol: Vec<(usize, usize)>,
    links: Vec<link_ui::Underline>,
    occurrences: Vec<(usize, usize, Usage)>,
    offset: usize,
    continued: bool,
    wrap_indicator: Option<usize>,
    change: Option<&'static str>,
    number: usize,
    current: bool,
    caret: Option<usize>,
    selection: Option<(usize, usize)>,
    extra_carets: Vec<usize>,
    extra_selections: Vec<(usize, usize)>,
    runs: Vec<Run>,
    marks: Vec<(usize, usize, u8)>,
    fold: Option<usize>,
    hint_col: Option<usize>,
    value: Option<(usize, String)>,
    debug: LineDebug,
    tests: Option<Box<test_marks::Decorations>>,
    coverage: Option<Box<coverage_marks::Mark>>,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct DebugMarks {
    points: Vec<usize>,
    verified: Vec<usize>,
    disabled: Vec<usize>,
    waiting: Vec<usize>,
    target: Option<usize>,
    current: Option<usize>,
    live: bool,
}

#[derive(Clone, Copy, Default, Debug, Eq, PartialEq, Hash)]
struct LineDebug {
    point: bool,
    disabled: bool,
    waiting: bool,
    target: bool,
    pending: bool,
    current: bool,
    hidden_points: usize,
    hidden_disabled: usize,
}

impl DebugMarks {
    fn line(&self, number: usize, hidden: usize) -> LineDebug {
        let end = number + hidden;
        let point = self.points.binary_search(&number).is_ok();
        let disabled = point && self.disabled.binary_search(&number).is_ok();
        let waiting = point && !disabled && self.waiting.binary_search(&number).is_ok();
        let count = |rows: &[usize]| {
            rows.partition_point(|&n| n <= end) - rows.partition_point(|&n| n <= number)
        };
        LineDebug {
            point,
            disabled,
            waiting,
            target: self.target.is_some_and(|at| (number..=end).contains(&at)),
            pending: point
                && !disabled
                && !waiting
                && self.live
                && self.verified.binary_search(&number).is_err(),
            current: self.current.is_some_and(|at| (number..=end).contains(&at)),
            hidden_points: count(&self.points),
            hidden_disabled: count(&self.disabled),
        }
    }
}

/// Pane-relative, vertically clipped portion of a reserved editor zone.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ZoneArea {
    pub y: f64,
    pub height: f64,
    pub offset: f64,
    pub full_height: f64,
}

pub(crate) fn zone_width(width: f64, minimap: bool) -> f64 {
    let reserve = if map_enabled(width, minimap) {
        minimap::WIDTH
    } else {
        0.
    };
    (width - reserve - 12.).max(0.)
}

#[derive(Clone, Copy)]
pub struct Viewport {
    palette: Cage<Arc<Palette>>,
    scopes: Cage<Option<Arc<Vec<Symbol>>>>,
    sticky: Cage<bool>,
    brackets: Cage<Brackets>,
    minimap: minimap::Minimap,
    map_visible: Cage<bool>,
    pub(crate) hover: HoverUi,
    pub(crate) values: debug_value_ui::ValueUi,
    inline: Cage<Option<Arc<Vec<devet_editor::debug_values::Inline>>>>,
    inline_points: inline_points::Points,
    semantic: Cage<Option<Arc<Vec<SemanticSpan>>>>,
    highlights: Cage<Option<Arc<occurrences::Highlights>>>,
    symbol: Cage<Option<SymbolMark>>,
    definition: Cage<Option<SymbolMark>>,
    active_inlay: Cage<Option<(u64, usize)>>,
    lenses: Cage<Option<Arc<LensGroups>>>,
    links: Cage<Option<link_ui::Links>>,
    changes: Cage<Option<Arc<Vec<ChangeSpan>>>>,
    lines: Cage<Vec<Line>>,
    drop_target: Cage<Option<(usize, usize, bool)>>,
    thumb: Cage<Style>,
    diagnostics: Cage<Vec<Diagnostic>>,
    debug: Cage<DebugMarks>,
    tests: Cage<Option<devet_testing::decorations::Projection>>,
    coverage: Cage<Option<CoverageMarks>>,
    test_icons: Cage<Option<crate::product_icon_ui::Icons>>,
    pub ime: Cage<Style>,
}

fn at(x: f64, y: f64) -> Style {
    Style::new()
        .position(Position::Absolute)
        .left(Length::Px(x))
        .top(Length::Px(y))
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct LensItem {
    pub id: u64,
    pub title: String,
    pub enabled: bool,
}
pub(crate) type LensGroups = std::collections::BTreeMap<usize, Vec<LensItem>>;

pub(crate) type LinkList = Arc<Vec<devet_editor::links::Link>>;

pub(crate) fn x(col: usize) -> f64 {
    GUTTER + col as f64 * CELL
}

fn continuation() -> impl Widget {
    use glory::render::{
        GraphicPoint, GraphicProps, GraphicStroke,
        PathCommand::{Line, Move},
        StrokeCap,
    };
    let p = GraphicPoint::new;
    glory::ui::graphic()
        .drawing(GraphicProps {
            width: 14.,
            height: 12.,
            commands: vec![
                Move(p(2., 1.)),
                Line(p(2., 7.)),
                Line(p(12., 7.)),
                Move(p(8., 3.)),
                Line(p(12., 7.)),
                Line(p(8., 11.)),
            ],
            stroke: Some(GraphicStroke {
                color: Color(116, 128, 151, 225),
                width: 1.35,
                cap: StrokeCap::Butt,
            }),
            ..Default::default()
        })
        .style(at(44., 6.).width(Length::Px(14.)).height(Length::Px(12.)))
}

#[cfg(test)]
fn line_widget(line: Line, send: impl Fn(crate::app::Action) + Clone + 'static) -> impl Widget {
    rendered_line(line, None, send)
}

fn rendered_line(
    line: Line,
    viewport: Option<Viewport>,
    send: impl Fn(crate::app::Action) + Clone + 'static,
) -> impl Widget {
    if line.zone.is_some() {
        return view().class("dv-line dv-zone");
    }
    if let Some(lens) = line.lens {
        return lens.widget(line.number, send);
    }
    let number = line.number.to_string();
    let colors = &line.chrome;
    let bg = if line.pinned {
        colors.pinned
    } else if line.debug.current {
        colors.execution
    } else if line.current {
        colors.line
    } else {
        None
    };
    let mut row = view().style(Style::new().bg(bg)).class(if line.pinned {
        "dv-line dv-pinned"
    } else if line.debug.current {
        "dv-line dv-execution"
    } else if line.current {
        "dv-line dv-current"
    } else {
        "dv-line"
    });
    if let Some(mark) = line.coverage {
        row = mark.paint(row, colors);
    }
    for (a, b) in line.find {
        row = row.fill(
            view().class("dv-find-range").style(
                at(x(a), 0.)
                    .bg(colors.range)
                    .width(Length::Px((x(b) - x(a)).max(3.)))
                    .height(Length::Px(LINE)),
            ),
        );
    }
    for (a, b) in line.search {
        row = row.fill(
            view().class("dv-search-hit").style(
                at(x(a), 0.)
                    .bg(if line.current {
                        colors.matched.or(colors.search)
                    } else {
                        colors.search
                    })
                    .width(Length::Px((x(b) - x(a)).max(3.)))
                    .height(Length::Px(LINE)),
            ),
        );
    }
    for (col, active) in line.guides {
        row = row.fill(
            view()
                .class(if active {
                    "dv-guide active-guide"
                } else {
                    "dv-guide"
                })
                .style(at(x(col), 0.).bg(colors.guides[usize::from(active)])),
        );
    }
    for (start, end, usage) in line.occurrences {
        row = row.fill(
            view()
                .class(match usage {
                    Usage::Text => "dv-occurrence",
                    Usage::Read => "dv-occurrence dv-read",
                    Usage::Write => "dv-occurrence dv-write",
                })
                .style(
                    at(x(start), 1.)
                        .bg(colors.occurrences[match usage {
                            Usage::Text => 0,
                            Usage::Read => 1,
                            Usage::Write => 2,
                        }])
                        .width(Length::Px(x(end) - x(start))),
                ),
        );
    }
    for (a, b) in line.linked {
        row = row.fill(
            view().class("dv-linked").style(
                at(x(a), 1.)
                    .bg(colors.linked)
                    .width(Length::Px((x(b) - x(a)).max(3.))),
            ),
        );
    }
    for (a, b) in line.symbol {
        let mut style = at(x(a), 0.)
            .width(Length::Px((x(b) - x(a)).max(3.)))
            .height(Length::Px(LINE))
            .bg(colors.symbol);
        if let Some([r, g, b, alpha]) = colors.symbol_border {
            style = style.border_color(Color(r, g, b, alpha));
        }
        row = row.fill(view().class("dv-symbol-flash").style(style));
    }
    for (a, b, active) in line.fields {
        row = row.fill(
            view()
                .class(if active {
                    "dv-field focused-field"
                } else {
                    "dv-field"
                })
                .style(
                    at(x(a), 2.)
                        .bg(colors.field)
                        .width(Length::Px((x(b) - x(a)).max(3.))),
                ),
        );
    }
    for (start, end) in line.selection.into_iter().chain(line.extra_selections) {
        row = row.fill(
            view().class("dv-selection").style(
                at(x(start), 0.)
                    .bg(if line.inactive_selection {
                        colors.inactive
                    } else {
                        colors.selection
                    })
                    .width(Length::Px(x(end) - x(start)))
                    .height(Length::Px(LINE)),
            ),
        );
    }
    for col in line.pairs {
        row = row.fill(
            view().class("dv-pair").style(
                at(x(col) - 1., 1.)
                    .bg(colors.pair)
                    .width(Length::Px(CELL + 2.)),
            ),
        );
    }
    for hint in line.hints {
        row = row.fill(
            text()
                .class(match (hint.active, hint.link, hint.kind) {
                    (true, true, _) => "dv-inlay hint-link hint-active",
                    (true, false, _) => "dv-inlay hint-active",
                    (_, true, _) => "dv-inlay hint-link",
                    (_, _, 1) => "dv-inlay hint-type",
                    (_, _, 2) => "dv-inlay hint-param",
                    _ => "dv-inlay",
                })
                .style(
                    at(x(hint.col), 3.)
                        .fg(colors.hint_fg)
                        .bg(colors.hint_bg)
                        .width(Length::Px(hint.cells as f64 * CELL)),
                )
                .selectable(false)
                .content(hint.label),
        );
    }
    for (col, mark) in line.inline_points {
        row = row.fill(inline_points::widget(col, mark.kind));
    }
    let severity = line.marks.iter().map(|m| m.2).min();
    let has_test = line.tests.as_ref().is_some_and(|tests| tests.has_run());
    if let Some(style) = line.change {
        let mut bar = at(26., 0.).bg(colors.changes[match style {
            "added" => 0,
            "changed" => 1,
            _ => 2,
        }]);
        if has_test && style == "removed" {
            bar = bar.width(Length::Px(3.)).height(Length::Px(7.));
        }
        row = row.fill(view().class(format!("dv-change dv-{style}")).style(bar));
    }
    if line.debug.point {
        row = row.fill(
            view()
                .class(if line.debug.disabled {
                    "dv-point dv-disabled"
                } else if line.debug.waiting {
                    "dv-point dv-waiting"
                } else if line.debug.pending {
                    "dv-point dv-pending"
                } else {
                    "dv-point"
                })
                .style(at(3., if severity.is_some() { 3. } else { 6. })),
        );
    }
    if line.debug.current {
        row = row.fill(
            text()
                .class("dv-arrow")
                .selectable(false)
                .style(at(15., 0.))
                .content("▶"),
        );
    }
    if line.debug.target {
        row = row.fill(
            view()
                .class("dv-run-target")
                .style(at(15., if line.debug.current { 19. } else { 10. })),
        );
    }
    if let Some(worst) = severity {
        let dot = if line.debug.point {
            at(5., 16.)
        } else {
            at(6., 9.)
        };
        row = row.fill(
            view()
                .class(format!("issue-dot severity-{worst}"))
                .style(dot.bg(colors.issue(worst))),
        );
    }
    if let Some(hidden) = line.fold {
        if !line.continued {
            row = row.fill(
                text()
                    .selectable(false)
                    .class(if hidden > 0 {
                        "dv-fold dv-closed"
                    } else {
                        "dv-fold"
                    })
                    .style(at(61., 0.).fg(colors.number))
                    .content(if hidden > 0 { "▶" } else { "▼" }),
            );
        }
        if hidden > 0
            && let Some(col) = line.hint_col
        {
            let unit = if hidden == 1 { "line" } else { "lines" };
            let (class, label) = match (line.debug.hidden_points, line.debug.hidden_disabled) {
                (0, _) => ("dv-hint", format!(" … {hidden} {unit} ")),
                (n, 0) => (
                    "dv-hint dv-break-hint",
                    format!(" … {hidden} {unit} · {n} BP "),
                ),
                (n, d) if n == d => (
                    "dv-hint dv-break-off",
                    format!(" … {hidden} {unit} · {n} BP off "),
                ),
                (n, d) => (
                    "dv-hint dv-break-hint",
                    format!(" … {hidden} {unit} · {n} BP ({d} off) "),
                ),
            };
            row = row.fill(
                text()
                    .selectable(false)
                    .class(class)
                    .style(at(x(col), 3.))
                    .content(label),
            );
        }
    }
    if let Some((col, value)) = line.value {
        row = row.fill(debug_value_ui::inline(value, col));
    }
    // Leave the selection background intact and the last two pixels of the
    // line for diagnostics. A link can have both decorations at once.
    for link in line.links {
        row = row.fill(link.widget());
    }
    for (from, to, severity) in line.marks {
        row = row.fill(
            view()
                .class(format!("issue-line severity-{severity}"))
                .style(
                    at(x(from), 21.)
                        .bg(colors.issue(severity))
                        .width(Length::Px(x(to) - x(from))),
                ),
        );
    }
    let runs = line
        .runs
        .into_iter()
        .map(|run| {
            let mut class = format!("dv-text {}", run.class);
            if run.ink.italic {
                class.push_str(" dv-italic");
            }
            if run.ink.strike {
                class.push_str(" dv-strike");
            }
            if run.ink.underline {
                class.push_str(" dv-underline");
            }
            let mut style = at(x(run.col), 0.).fg(run.ink.fg);
            if run.ink.bold {
                style = style.font_weight(700.);
            }
            text()
                .selectable(false)
                .class(class)
                .style(style)
                .content(run.value)
        })
        .collect::<Vec<_>>();
    // The test action occupies the gap between the change bar and number.
    // Stack longer numbers below it rather than shrinking them into 14px.
    let stacked = has_test && line.number >= 100;
    let (room, size): (f64, f64) = if stacked {
        (28., 11.)
    } else if has_test {
        (14., 14.)
    } else {
        (32., 14.)
    };
    let number_size = (room / (number.len() as f64 * CELL / 16.)).min(size);
    if line.continued {
        row = row.fill(continuation());
    } else {
        row = row.fill(
            text()
                .selectable(false)
                .class(match (stacked, line.debug.current, line.current) {
                    (true, true, _) => "dv-number dv-stacked dv-stopped",
                    (true, _, true) => "dv-number dv-stacked dv-bright",
                    (true, _, _) => "dv-number dv-stacked",
                    (_, true, _) => "dv-number dv-stopped",
                    (_, _, true) => "dv-number dv-bright",
                    _ => "dv-number",
                })
                .style(
                    at(
                        58. - number.len() as f64 * CELL * number_size / 16.,
                        if stacked { 12. } else { 0. },
                    )
                    .font_size(number_size)
                    .fg(if line.current {
                        colors.current_number.or(colors.number)
                    } else {
                        colors.number
                    }),
                )
                .content(number),
        );
    }
    row = row.fill(runs);
    if let Some(col) = line.wrap_indicator {
        row = row.fill(
            text()
                .selectable(false)
                .class("dv-wrap-indicator")
                .style(at(x(col), 0.).fg(colors.whitespace))
                .content("↩"),
        );
    }
    if let Some(col) = line.caret {
        row = row.fill(
            view()
                .class("dv-caret")
                .style(at(x(col), 2.).bg(colors.caret)),
        );
    }
    for col in line.extra_carets {
        row = row.fill(
            view()
                .class("dv-caret dv-secondary")
                .style(at(x(col), 2.).bg(colors.secondary)),
        );
    }
    if let (Some(tests), Some(viewport)) = (line.tests, viewport) {
        row = tests.append(row, viewport, send);
    }
    row
}

impl Viewport {
    pub fn new(s: &Scope) -> Self {
        Self {
            scopes: s.cage(None),
            palette: s.cage(Arc::default()),
            sticky: s.cage(true),
            minimap: minimap::Minimap::new(s),
            brackets: s.cage(Brackets::default()),
            map_visible: s.cage(false),
            hover: HoverUi::new(s),
            values: debug_value_ui::ValueUi::new(s),
            inline: s.cage(None),
            inline_points: inline_points::Points::new(s),
            semantic: s.cage(None),
            highlights: s.cage(None),
            symbol: s.cage(None),
            definition: s.cage(None),
            active_inlay: s.cage(None),
            lenses: s.cage(None),
            links: s.cage(None),
            lines: s.cage(Vec::new()),
            drop_target: s.cage(None),
            thumb: s.cage(Style::new()),
            diagnostics: s.cage(vec![]),
            debug: s.cage(DebugMarks::default()),
            tests: s.cage(None),
            coverage: s.cage(None),
            test_icons: s.cage(None),
            changes: s.cage(None),
            ime: s.cage(Style::new()),
        }
    }

    pub(crate) fn changes(self, spans: Option<Arc<Vec<ChangeSpan>>>) {
        if !self.changes.with_untracked(|old| match (old, &spans) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }) {
            self.changes.revise(|v| *v = spans);
        }
    }
    pub(crate) fn active_inlay(self, part: Option<(u64, usize)>) {
        crate::ui::set(self.active_inlay, part);
    }
    pub(crate) fn lenses(self, groups: Option<Arc<LensGroups>>) {
        if !self.lenses.with_untracked(|old| match (old, &groups) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }) {
            self.lenses.revise(|old| *old = groups);
        }
    }

    /// Check the actual mounted rows: sticky headers replace anything behind
    /// them and should still receive normal header clicks.
    pub(crate) fn is_lens(self, y: f64) -> bool {
        y.is_finite()
            && y >= TOP
            && self.lines.with_untracked(|lines| {
                lines
                    .get(((y - TOP) / LINE) as usize)
                    .is_some_and(|l| l.lens.is_some())
            })
    }

    /// Use the painted slots, not the unoccluded projection. Sticky rows
    /// and the space above the first row remain normal editor input areas.
    pub(crate) fn in_zone(self, y: f64) -> bool {
        y.is_finite()
            && y >= TOP
            && self.lines.with_untracked(|lines| {
                lines
                    .get(((y - TOP) / LINE) as usize)
                    .is_some_and(|line| line.zone.is_some())
            })
    }

    pub(crate) fn zone_area(self, id: u64) -> Option<ZoneArea> {
        self.lines.with_untracked(|lines| {
            let (slot, offset, rows) = lines.iter().enumerate().find_map(|(slot, line)| {
                let (key, offset, rows) = line.zone?;
                (key == id).then_some((slot, offset, rows))
            })?;
            Some(ZoneArea {
                y: TOP + LINE * slot as f64,
                height: LINE * (rows - offset).min(lines.len() - slot) as f64,
                offset: LINE * offset as f64,
                full_height: LINE * rows as f64,
            })
        })
    }

    /// A context click targets the displayed source line, even where a
    /// sticky header covers another row or a wrapped line continues.
    pub(crate) fn gutter_line(self, x: f64, y: f64) -> Option<usize> {
        if !x.is_finite() || !y.is_finite() || y < TOP || !(break_margin(x) || line_margin(x)) {
            return None;
        }
        self.lines.with_untracked(|lines| {
            lines
                .get(((y - TOP) / LINE) as usize)
                .filter(|line| line.lens.is_none() && line.number > 0)
                .map(|line| line.number)
        })
    }

    pub(crate) fn semantics(self, spans: Option<Arc<Vec<SemanticSpan>>>) {
        if !self.semantic.with_untracked(|old| match (old, &spans) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }) {
            self.semantic.revise(|v| *v = spans);
        }
    }
    pub(crate) fn highlights(self, value: Option<Arc<occurrences::Highlights>>) {
        if !self.highlights.with_untracked(|old| match (old, &value) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }) {
            self.highlights.revise(|v| *v = value);
        }
    }
    #[cfg(test)]
    pub(crate) fn occurrence_source(self) -> Option<Arc<occurrences::Highlights>> {
        self.highlights.get_untracked()
    }
    pub(crate) fn symbol_mark(self, mark: Option<SymbolMark>) {
        crate::ui::set(self.symbol, mark);
    }
    pub(crate) fn clear_symbol_mark(self) {
        self.symbol_mark(None);
        if self
            .lines
            .with_untracked(|lines| lines.iter().any(|l| !l.symbol.is_empty()))
        {
            self.lines.revise(|lines| {
                for line in lines {
                    line.symbol.clear();
                }
            });
        }
    }
    #[cfg(test)]
    pub(crate) fn painted_symbol(self) -> Vec<(usize, usize, usize)> {
        self.lines.with_untracked(|lines| {
            lines
                .iter()
                .flat_map(|line| line.symbol.iter().map(move |&(a, b)| (line.number, a, b)))
                .collect()
        })
    }
    pub(crate) fn diagnostic_at(self, line: usize, column: usize) -> Option<Diagnostic> {
        self.diagnostics.with_untracked(|issues| {
            issues
                .iter()
                .filter(|d| {
                    let start = (d.line, d.column);
                    let end = (d.end_line, d.end_column);
                    start <= (line, column) && ((line, column) < end || start == (line, column))
                })
                .min_by_key(|d| d.severity)
                .cloned()
        })
    }
    pub(crate) fn map_at(self, width: f64, x: f64) -> bool {
        self.map_visible.get_untracked() && x >= width - minimap::WIDTH && x < width
    }
    pub(crate) fn map_target(self, y: f64) -> Option<usize> {
        if self.map_visible.get_untracked() {
            self.minimap.target(y)
        } else {
            None
        }
    }
    pub fn mark(self, issues: &[Diagnostic]) {
        if self
            .diagnostics
            .with_untracked(|old| old.as_slice() != issues)
        {
            self.diagnostics.revise(|v| *v = issues.to_vec());
        }
    }

    pub fn debug_marks(
        self,
        points: &[usize],
        verified: &[usize],
        disabled: &[usize],
        waiting: &[usize],
        current: Option<usize>,
        target: Option<usize>,
        live: bool,
    ) {
        if self.debug.with_untracked(|old| {
            old.points == points
                && old.verified == verified
                && old.disabled == disabled
                && old.waiting == waiting
                && old.current == current
                && old.target == target
                && old.live == live
        }) {
            return;
        }
        self.debug.revise(|state| {
            state.points.clear();
            state.points.extend_from_slice(points);
            state.points.sort_unstable();
            state.points.dedup();
            state.verified.clear();
            state.verified.extend_from_slice(verified);
            state.verified.sort_unstable();
            state.disabled.clear();
            state.disabled.extend_from_slice(disabled);
            state.disabled.sort_unstable();
            state.disabled.dedup();
            state.waiting.clear();
            state.waiting.extend_from_slice(waiting);
            state.waiting.sort_unstable();
            state.waiting.dedup();
            state.current = current.filter(|&line| line > 0);
            state.target = target;
            state.live = live;
        });
    }
    pub(crate) fn inline_values(self, rows: Option<Arc<Vec<devet_editor::debug_values::Inline>>>) {
        if !self.inline.with_untracked(|old| match (old, &rows) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }) {
            self.inline.revise(|v| *v = rows);
        }
    }

    pub(crate) fn inline_at(self, point: (f64, f64)) -> Option<(usize, u64)> {
        if point.1 < TOP {
            return None;
        }
        self.lines.with_untracked(|lines| {
            let line = lines.get(((point.1 - TOP) / LINE) as usize)?;
            let (col, text) = line.value.as_ref()?;
            if !(x(*col)..x(*col + text.width())).contains(&point.0) {
                return None;
            }
            self.inline.with_untracked(|rows| {
                let rows = rows.as_ref()?;
                let row = &rows[rows
                    .binary_search_by_key(&line.number, |row| row.line)
                    .ok()?];
                let (_, target) = row
                    .targets
                    .iter()
                    .rev()
                    .find(|(start, _)| x(*col + row.text[..*start].width()) <= point.0)?;
                Some((line.number, *target))
            })
        })
    }

    #[cfg(test)]
    pub(crate) fn painted_value(self, number: usize) -> Option<(String, (f64, f64))> {
        self.lines.with_untracked(|lines| {
            lines.iter().enumerate().find_map(|(i, line)| {
                let (col, text) = line.value.as_ref()?;
                (line.number == number)
                    .then(|| (text.clone(), (x(*col) + 2., TOP + LINE * i as f64 + 4.)))
            })
        })
    }

    pub(crate) fn line_anchor(self, line: usize) -> Option<f64> {
        self.lines.with_untracked(|rows| {
            let i = rows
                .iter()
                .position(|r| r.lens.is_none() && r.number == line && line > 0)?;
            Some(TOP + i as f64 * LINE)
        })
    }

    pub fn caret(self) -> Option<(f64, f64)> {
        self.lines.with_untracked(|lines| {
            lines
                .iter()
                .enumerate()
                .find_map(|(i, l)| l.caret.map(|col| (x(col), TOP + LINE * i as f64)))
        })
    }

    /// Position the native input anchor in the owning pane. Embedded editors
    /// share the pane's input, but have their own virtual rows and scroll.
    pub(crate) fn mirror_ime(self, from: Viewport, dx: f64, dy: f64) {
        if let Some((left, top)) = from.caret() {
            crate::ui::set(self.ime, at(left + dx, top + dy));
        }
    }

    pub(crate) fn drop_marker(self, location: Option<(usize, usize, bool)>) {
        let location = location.filter(|&(slot, _, _)| {
            self.lines
                .with_untracked(|lines| lines.get(slot).is_none_or(|line| line.zone.is_none()))
        });
        crate::ui::set(self.drop_target, location);
    }
    fn drop_widget(self) -> impl Widget {
        let base = self.drop_target.map(|point| {
            match point {
                Some((_, _, true)) => "dv-drop dv-copy",
                Some(_) => "dv-drop",
                None => "hidden",
            }
            .to_owned()
        });
        let position = self.drop_target.map(|point| {
            let (row, col, _) = point.unwrap_or_default();
            at(x(col), TOP + row as f64 * LINE + 1.)
        });
        view().class(base).style(position).fill(
            (0..6)
                .map(|i| view().class("dv-drop-dot").style(at(0., i as f64 * 4.)))
                .collect::<Vec<_>>(),
        )
    }

    pub fn widget(self, bus: crate::app::Bus) -> impl Widget {
        self.widget_with(move |action| bus.send(action))
    }

    pub(crate) fn widget_with(
        self,
        send: impl Fn(crate::app::Action) + Clone + 'static,
    ) -> impl Widget {
        view()
            .class("dv-viewport")
            .style(self.palette.map(|p| Style::new().bg(p.chrome.base)))
            .fill((
                each(self.lines)
                    .key(Clone::clone)
                    .seed(move |line| rendered_line(line, Some(self), send.clone())),
                self.minimap.widget(),
                view().class("dv-thumb").style(self.thumb),
                self.drop_widget(),
            ))
    }

    pub fn clear(self) {
        self.drop_marker(None);
        self.scopes.revise(|s| *s = None);
        self.semantics(None);
        self.highlights(None);
        self.symbol_mark(None);
        self.definition_link(None);
        self.active_inlay(None);
        self.lenses(None);
        self.test_marks(None);
        self.coverage_marks(None);
        self.links(None, None);
        self.minimap.clear();
        self.hover.clear();
        self.values.clear();
        self.inline_values(None);
        self.set_inline_points(Vec::new());
        self.map_visible.revise(|v| *v = false);
        self.lines.revise(Vec::clear);
        self.thumb.revise(|style| *style = Style::new());
        self.debug_marks(&[], &[], &[], &[], None, None, false);
    }

    pub(crate) fn scopes(self, enabled: bool, symbols: Option<Arc<Vec<Symbol>>>) {
        crate::ui::set(self.sticky, enabled);
        if !self.scopes.with_untracked(|old| match (old, &symbols) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }) {
            self.scopes.revise(|s| *s = symbols);
        }
    }

    /// A pinned row covers a normal row without shifting the scroll origin.
    pub(crate) fn deepest_header(self) -> Option<usize> {
        self.lines.with_untracked(|lines| {
            lines
                .iter()
                .take_while(|l| l.pinned)
                .last()
                .map(|l| l.number - 1)
        })
    }

    pub(crate) fn pinned(self, y: f64) -> Option<usize> {
        if y < TOP {
            return None;
        }
        let index = ((y - TOP) / LINE) as usize;
        self.lines
            .with_untracked(|lines| lines.get(index).filter(|l| l.pinned).map(|l| l.number - 1))
    }

    #[cfg(test)]
    pub fn render(
        self,
        doc: &Document,
        ed: &mut Editor,
        width: f64,
        height: f64,
        reveal: bool,
        focused: bool,
        minimap: bool,
    ) {
        self.render_scoped(doc, ed, width, height, reveal, focused, minimap, &[], &[]);
    }

    pub(crate) fn render_scoped(
        self,
        doc: &Document,
        ed: &mut Editor,
        width: f64,
        height: f64,
        reveal: bool,
        focused: bool,
        minimap: bool,
        find_ranges: &[std::ops::Range<usize>],
        search_ranges: &[std::ops::Range<usize>],
    ) {
        let visible = rows(height);
        let show_map = map_enabled(width, minimap);
        crate::ui::set(self.map_visible, show_map);
        let cols = columns(width, minimap);
        ed.resize_wrap(doc, cols);
        let fixed = ed.wrapping() && ed.wrap_rules().fixed;
        let inline_points = self.inline_points.project(doc, ed);
        let count = ed.row_count(doc);
        let max_top = count.saturating_sub(visible);
        let current = ed.row_at(doc, ed.head);
        let mut min_top = 0;
        if reveal {
            let last = reveal_through(doc, ed, current, visible);
            min_top = last.saturating_sub(visible - 1);
            ed.top = ed.top.min(current).max(min_top);
            if !ed.wrapping() || fixed {
                let col = ed
                    .screen_row(doc, current)
                    .map_or(0, |r| ed.display_column(doc, r, ed.head));
                ed.left = reveal_offset(ed.left, col, cols);
            }
        }
        if ed.wrapping() {
            let available = cols
                .saturating_sub(usize::from(ed.wrap_rules().indicator))
                .max(1);
            ed.left = if fixed {
                ed.left.min(ed.layout_key().0.saturating_sub(available))
            } else {
                0
            };
        }
        ed.top = ed.top.min(max_top);
        let mut headers = Vec::new();
        if self.sticky.get_untracked() && ed.top > 0 {
            self.scopes.with_untracked(|symbols| {
                let scopes = symbols.as_deref().map(Vec::as_slice).unwrap_or_default();
                loop {
                    headers = sticky::headers(doc, ed, scopes, ed.top, visible);
                    // Moving up with the keyboard must never leave the caret
                    // under a header. Scrolling by hand keeps the requested top.
                    if !reveal || current >= ed.top + headers.len() || ed.top == 0 {
                        break;
                    }
                    let top = current.saturating_sub(headers.len()).max(min_top);
                    if ed.top == top {
                        // Let the caret and its attached widget use the
                        // available rows, even deep inside a nested scope.
                        headers.truncate(current - ed.top);
                        break;
                    }
                    ed.top = top;
                }
            });
        }

        let mut lines = Vec::with_capacity(visible);
        let palette = self.palette.get_untracked();
        let semantic_source = self.semantic.get_untracked();
        let semantic = semantic_source
            .as_deref()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let highlights = self
            .highlights
            .get_untracked()
            .filter(|h| h.id == doc.id && h.revision == doc.revision);
        let symbol = self
            .symbol
            .get_untracked()
            .filter(|mark| mark.doc == doc.id && mark.revision == doc.revision);
        let active_inlay = self.active_inlay.get_untracked();
        let lenses = self.lenses.get_untracked();
        let tests = self
            .tests
            .get_untracked()
            .filter(|p| p.doc == doc.id && p.revision == doc.revision);
        let coverage = self
            .coverage
            .get_untracked()
            .filter(|p| p.doc == doc.id && p.revision == doc.revision);
        let links = self.prepare_links(doc, ed);
        let definition = self.definition.get_untracked().filter(|mark| {
            mark.doc == doc.id
                && mark.revision == doc.revision
                && !mark.bytes.is_empty()
                && doc.text.get(mark.bytes.clone()).is_some()
        });
        let mut physical = None;
        let mut lexical: Arc<[Token]> = Arc::default();
        let mut first_column = 1;
        let issues = self.diagnostics.with_untracked(|d| !d.is_empty());
        let tab_width = ed.indent_options().width();
        self.brackets.revise(|b| b.sync_with_tab(doc, tab_width));
        let pair = self.brackets.with_untracked(|b| b.pair(ed.head));
        let fields = ed.snippet_ranges(doc);
        let linked = ed.linked_ranges(doc);
        for screen in ed.top..count.min(ed.top + visible) {
            let header = headers
                .get(screen - ed.top)
                .and_then(|&line| ed.folds().start(line));
            if header.is_none()
                && let Some(zone) = ed.zone_at(doc, screen)
            {
                // rows() always returns at least one for navigation, but a
                // clipped pane may not contain even one whole widget row.
                if height >= TOP + LINE {
                    lines.push(Line {
                        zone: Some((zone.id, zone.offset, zone.rows)),
                        ..Line::default()
                    });
                }
                continue;
            }
            if header.is_none()
                && let Some(line) = ed.lens_line(doc, screen)
            {
                let offset = ed.folds().start(line).unwrap();
                let items = lenses
                    .as_ref()
                    .and_then(|g| g.get(&line))
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                lines.push(Line {
                    number: line + 1,
                    offset,
                    lens: Some(lens_ui::LensRow::new_with_tab(
                        &doc.text[offset..],
                        ed.left,
                        cols,
                        tab_width,
                        items,
                    )),
                    ..Line::default()
                });
                continue;
            }
            let row = header.map_or(screen, |byte| ed.row_at(doc, byte));
            let Some(segment) = ed.screen_row(doc, row) else {
                break;
            };
            let start = ed.folds().start(segment.line).unwrap();
            if physical != Some(segment.line) || header.is_some() {
                // Wrap segments, sticky headers and the other pane share the physical line.
                lexical = display_tokens(doc, ed, segment.line, start);
                if issues {
                    first_column = 1 + doc.text[start..segment.start].encode_utf16().count();
                }
                physical = header.is_none().then_some(segment.line);
            }
            let source = &doc.text[segment.start..segment.end];
            let hints = ed.inlays(doc, segment.start, segment.end);
            let mut line = self.brackets.with_untracked(|brackets| {
                paint_line(
                    source,
                    segment.start,
                    segment.line + 1,
                    ed,
                    cols,
                    focused && header.is_none(),
                    Slice {
                        indent: segment.indent,
                        last: segment.last,
                        continued: !segment.first,
                        physical_start: start,
                        hints,
                        inline_points: inline_points.as_deref(),
                        active_inlay,
                        brackets: Some(brackets),
                        pair,
                        palette: &palette,
                        allow_selection: header.is_none(),
                        lexical: &lexical,
                        semantic,
                        find_ranges,
                        search_ranges,
                        linked,
                        symbol: symbol.as_ref().map(|m| &m.bytes),
                        links: if header.is_some() {
                            None
                        } else {
                            link_ui::Cursor::row(
                                links.as_ref(),
                                definition.as_ref(),
                                segment.start,
                                palette.link(),
                            )
                        },
                        occurrences: highlights
                            .as_ref()
                            .map(|h| h.source.row(&doc.text, segment.start)),
                        current: current == row && header.is_none(),
                    },
                    |byte| ed.row_at(doc, byte) == row,
                )
            });
            line.pinned = header.is_some();
            if !segment.last && ed.wrap_rules().indicator && !line.pinned {
                line.wrap_indicator = ed.layout_key().0.checked_sub(ed.left).filter(|&c| c < cols);
            }
            if line.pinned {
                line.selection = None;
                line.extra_selections.clear();
            }
            line.guides = self
                .brackets
                .with_untracked(|b| b.guides(segment.line, ed.head))
                .into_iter()
                .filter_map(|(col, active)| {
                    if col < ed.left
                        || col >= ed.left + cols
                        || !segment.first && col >= segment.indent
                    {
                        None
                    } else {
                        Some((col - ed.left, active))
                    }
                })
                .collect();
            for (field, active) in &fields {
                if field.end < segment.start
                    || field.start > segment.end
                    || (!segment.last && field.start == segment.end)
                    || (!field.is_empty() && field.end == segment.start)
                {
                    continue;
                }
                let a = ed.display_column(doc, segment, field.start);
                let b = ed.display_column(doc, segment, field.end);
                if b >= ed.left && a < ed.left + cols {
                    line.fields
                        .push((a.saturating_sub(ed.left), (b - ed.left).min(cols), *active));
                }
            }
            line.fold = ed.folds().marker(segment.line);
            // hint_col follows the final glyph and all language inlays. It
            // exists only on the last wrapped segment with a visible EOL.
            if !line.pinned
                && line.fold.unwrap_or(0) == 0
                && let Some(col) = line.hint_col
            {
                line.value = self.inline.with_untracked(|rows| {
                    let rows = rows.as_ref()?;
                    let i = rows
                        .binary_search_by_key(&line.number, |row| row.line)
                        .ok()?;
                    let col = col + 1;
                    let room = cols.saturating_sub(col + 1);
                    if room < 4 {
                        return None;
                    }
                    let text = debug_value_ui::fit(&rows[i].text, room);
                    (!text.is_empty()).then_some((col, text))
                });
            }
            line.change = self.changes.with_untracked(|marks| {
                let ranges = marks.as_ref()?;
                let first = ranges.partition_point(|m| m.end < line.number);
                ranges
                    .get(first)
                    .filter(|m| m.start <= line.number + line.fold.unwrap_or(0))
                    .map(|m| m.style)
            });
            line.debug = self
                .debug
                .with_untracked(|state| state.line(line.number, line.fold.unwrap_or(0)));
            if !segment.first {
                line.debug.point = false;
                line.debug.disabled = false;
                line.debug.waiting = false;
                line.debug.pending = false;
                line.debug.target = false;
            }
            if issues {
                let next_column = first_column + source.encode_utf16().count();
                self.diagnostics.with_untracked(|issues| {
                    for d in issues
                        .iter()
                        .filter(|d| d.line <= line.number && line.number <= d.end_line)
                    {
                        if !segment.last && d.line == line.number && d.column >= next_column {
                            continue;
                        }
                        if let Some((from, to, severity)) = marker(
                            source,
                            line.number,
                            first_column,
                            ed.left,
                            cols.saturating_sub(segment.indent),
                            hints,
                            segment.start,
                            d,
                            ed.indent_options().width(),
                        ) {
                            line.marks
                                .push((from + segment.indent, to + segment.indent, severity));
                        }
                    }
                });
                first_column = next_column;
            }
            if let Some(projection) = &tests {
                line.tests = test_marks::project(projection, &line, cols, &palette.theme);
            }
            if let Some(marks) = &coverage {
                line.coverage = marks.project(&line, cols);
            }
            lines.push(line);
        }
        if self.lines.with_untracked(|old| old != &lines) {
            self.lines.revise(|old| *old = lines);
            if let Some(target) = self.drop_target.get_untracked() {
                self.drop_marker(Some(target));
            }
        }
        self.mirror_ime(self, 0., 0.);
        let mut style = Style::new();
        if show_map {
            self.changes.with_untracked(|changes| {
                self.diagnostics.with_untracked(|issues| {
                    self.minimap.render_themed(
                        doc,
                        ed,
                        height,
                        visible,
                        changes.as_deref().map(Vec::as_slice).unwrap_or_default(),
                        issues,
                        &palette.theme,
                        &palette.language,
                        semantic_source.as_ref(),
                        coverage.as_ref().filter(|c| c.minimap).map(|c| &c.lines),
                    )
                })
            });
        } else {
            self.minimap.clear();
        }
        if max_top > 0 {
            let size = (height * visible as f64 / count as f64)
                .max(24.)
                .min(height.max(0.));
            let top = (height - size) * ed.top as f64 / max_top as f64;
            style = style
                .top(Length::Px(top))
                .height(Length::Px(size))
                .bg(palette.chrome.slider);
        }
        if self.thumb.with_untracked(|old| old != &style) {
            self.thumb.revise(|old| *old = style);
        }
    }
}

fn map_enabled(width: f64, enabled: bool) -> bool {
    enabled && width >= 460.0
}

pub fn columns(width: f64, minimap: bool) -> usize {
    let reserve = if map_enabled(width, minimap) {
        minimap::WIDTH
    } else {
        0.
    };
    (((width - reserve - GUTTER - 12.) / CELL).floor() as usize).max(1)
}

fn reveal_offset(first: usize, target: usize, capacity: usize) -> usize {
    first.min(target).max(target.saturating_sub(capacity - 1))
}

fn line_end(doc: &Document, ed: &Editor, line: usize) -> usize {
    ed.folds()
        .start(line + 1)
        .map_or(doc.text.len(), |next| next - 1)
}

/// Keep as much as possible of the zone immediately after this physical
/// line in view. Never scroll the caret away for a long wrap or a tall zone.
fn reveal_through(doc: &Document, ed: &Editor, current: usize, visible: usize) -> usize {
    if !ed.has_view_zones() || visible < 2 {
        return current;
    }
    let Some(segment) = ed.screen_row(doc, current) else {
        return current;
    };
    let end = if segment.last {
        current
    } else {
        ed.row_at(doc, line_end(doc, ed, segment.line))
    };
    let limit = current.saturating_add(visible - 1);
    if end >= limit {
        return current;
    }
    let mut next = end + 1;
    while next <= limit
        && let Some(zone) = ed.zone_at(doc, next)
    {
        if ed
            .screen_row(doc, next)
            .is_none_or(|row| row.line != segment.line)
        {
            break;
        }
        next += zone.rows - zone.offset;
    }
    if next == end + 1 {
        current
    } else {
        (next - 1).min(limit)
    }
}

fn cells_with_tab(g: &str, tab_width: usize) -> usize {
    if g == "\t" { tab_width } else { g.width() }
}

// Convert UTF-16 diagnostics to display cells without splitting graphemes.
#[allow(clippy::too_many_arguments)]
fn marker(
    source: &str,
    number: usize,
    first_column: usize,
    left: usize,
    cols: usize,
    hints: &[Inlay],
    offset: usize,
    d: &Diagnostic,
    tab_width: usize,
) -> Option<(usize, usize, u8)> {
    let start = if number == d.line { d.column } else { 1 };
    let end = if number == d.end_line {
        d.end_column
    } else {
        usize::MAX
    };
    if end <= first_column && (number != d.line || start < first_column) {
        return None;
    }
    let mut units = first_column;
    let (mut lo, mut hi) = (0, 0);
    let mut injected = hints.iter().peekable();
    for (byte, g) in source.grapheme_indices(true) {
        if let Some(h) = injected.next_if(|h| h.byte == offset + byte) {
            if units <= start {
                lo += h.cells();
            }
            if units < end {
                hi += h.cells();
            }
        }
        if units >= end && units >= start {
            break;
        }
        let size = cells_with_tab(g, tab_width);
        if units < start {
            lo += size;
        }
        if units < end {
            hi += size;
        }
        units += g.encode_utf16().count();
        if lo >= left + cols {
            return None;
        }
    }
    hi = hi.max(lo + 1);
    if hi <= left {
        return None;
    }
    Some((lo.saturating_sub(left), (hi - left).min(cols), d.severity))
}

// Generated lines retain their lexical effect on subsequent lines, but
// don't allocate a giant token array just to draw a clipped viewport.
fn display_tokens(doc: &Document, ed: &Editor, line: usize, start: usize) -> Arc<[Token]> {
    let end = ed.folds().start(line + 1).map_or(doc.text.len(), |n| n - 1);
    if end - start <= 16_384 {
        doc.line_syntax(start).tokens
    } else {
        Arc::default()
    }
}

struct Slice<'a> {
    palette: &'a Palette,
    allow_selection: bool,
    hints: &'a [Inlay],
    inline_points: Option<&'a inline_points::Projection>,
    active_inlay: Option<(u64, usize)>,
    brackets: Option<&'a Brackets>,
    pair: Option<(usize, usize)>,
    indent: usize,
    last: bool,
    continued: bool,
    current: bool,
    physical_start: usize,
    lexical: &'a [Token],
    semantic: &'a [SemanticSpan],
    find_ranges: &'a [std::ops::Range<usize>],
    search_ranges: &'a [std::ops::Range<usize>],
    linked: &'a [std::ops::Range<usize>],
    symbol: Option<&'a std::ops::Range<usize>>,
    links: Option<link_ui::Cursor<'a>>,
    occurrences: Option<occurrences::Row<'a>>,
}

#[cfg(test)]
fn visible_line(
    source: &str,
    language: &str,
    offset: usize,
    number: usize,
    ed: &Editor,
    cols: usize,
    focused: bool,
) -> Line {
    paint_line(
        source,
        offset,
        number,
        ed,
        cols,
        focused,
        Slice {
            current: (offset..=offset + source.len()).contains(&ed.head),
            indent: 0,
            last: true,
            continued: false,
            physical_start: offset,
            hints: &[],
            inline_points: None,
            active_inlay: None,
            brackets: None,
            pair: None,
            palette: &Palette::default(),
            allow_selection: true,
            lexical: &crate::syntax::tokens(source, language),
            semantic: &[],
            find_ranges: &[],
            search_ranges: &[],
            linked: &[],
            symbol: None,
            links: None,
            occurrences: None,
        },
        |_| true,
    )
}

/// Paint from the same projected cell coordinates used by pointer hits.
/// Group adjacent glyphs within one part, never across a padding gap.
fn paint_hint(
    hint: &Inlay,
    origin: usize,
    left: usize,
    right: usize,
    active: Option<(u64, usize)>,
    runs: &mut Vec<HintRun>,
) {
    let mut cell = 0;
    for glyph in hint.label.graphemes(true) {
        let n = glyph.width();
        let start = origin + cell;
        let piece = hint.piece_at(cell);
        cell += n;
        if start + n > right {
            break;
        }
        if start < left || n == 0 {
            continue;
        }
        let col = start - left;
        let part = piece.map(|p| (p.id, p.part));
        if let Some(last) = runs.last_mut()
            && last.part == part
            && last.col + last.cells == col
            && last.kind == hint.kind
        {
            last.label.push_str(glyph);
            last.cells += n;
        } else {
            runs.push(HintRun {
                col,
                cells: n,
                kind: hint.kind,
                label: glyph.to_owned(),
                part,
                link: piece.is_some_and(|p| p.link),
                active: part.is_some() && part == active,
            });
        }
    }
}

fn paint_line(
    source: &str,
    offset: usize,
    number: usize,
    ed: &Editor,
    cols: usize,
    focused: bool,
    slice: Slice<'_>,
    on_row: impl Fn(usize) -> bool,
) -> Line {
    let current = slice.current;
    let mut line = Line {
        chrome: slice.palette.chrome.clone(),
        inactive_selection: !focused
            && slice.palette.chrome.inactive != slice.palette.chrome.selection,
        offset,
        continued: slice.continued,
        number,
        current,
        ..Line::default()
    };
    let selected = ed.head.min(ed.anchor)..ed.head.max(ed.anchor);
    let extra = ed.secondary();
    let mut index = extra.partition_point(|c| c.range().end < offset);
    let right = ed.left.saturating_add(cols);
    let mut col = slice.indent;
    let first = slice
        .lexical
        .partition_point(|(range, _)| range.end <= offset - slice.physical_start);
    let mut colors = slice.lexical[first..].iter().peekable();
    let mut occurrences = slice.occurrences;
    let mut links = slice.links;
    let mut search =
        &slice.search_ranges[slice.search_ranges.partition_point(|r| r.end < offset)..];
    let mut find = &slice.find_ranges[slice.find_ranges.partition_point(|r| r.end < offset)..];
    let mut linked = &slice.linked[slice.linked.partition_point(|r| r.end < offset)..];
    let mut semantic = &slice.semantic[slice.semantic.partition_point(|s| s.end <= offset)..];

    // The sentinel represents the newline, so selecting an empty line has a
    // visible result and the caret can sit immediately after the final glyph.
    let mut hints = slice.hints.iter().peekable();
    for (byte, glyph) in source.grapheme_indices(true).chain([(source.len(), "")]) {
        if (!glyph.is_empty() || slice.last)
            && let Some(hint) = hints.next_if(|h| h.byte == offset + byte)
        {
            let size = hint.cells();
            if col + size > ed.left && col < right {
                let mut end = right;
                if let Some(mark) = slice.inline_points.and_then(|p| p.at(hint.byte)) {
                    let start = col + size - inline_points::CELLS;
                    if start >= ed.left && col + size <= right {
                        line.inline_points.push((start - ed.left, mark));
                    }
                    end = end.min(start);
                }
                if col < end {
                    paint_hint(hint, col, ed.left, end, slice.active_inlay, &mut line.hints);
                }
            }
            col += size;
        }
        if col >= right && !(glyph.is_empty() && ed.wrapping() && col == right) {
            break;
        }
        let start = col;
        let width = if glyph.is_empty() {
            1
        } else {
            cells_with_tab(glyph, ed.indent_options().width())
        };
        col += width;
        if col <= ed.left {
            continue;
        }
        let local = start.saturating_sub(ed.left);
        if slice.last && glyph.is_empty() && start >= ed.left {
            line.hint_col = Some(local + 1);
        }
        if focused && current && offset + byte == ed.head && start >= ed.left {
            line.caret = Some(local);
        }
        if glyph.is_empty() && !slice.last {
            if focused
                && extra.get(index).is_some_and(|c| c.head == offset + byte)
                && on_row(offset + byte)
            {
                line.extra_carets.push(local);
            }
            break;
        }
        if selected.contains(&(offset + byte)) {
            let high = col.min(right) - ed.left;
            line.selection.get_or_insert((local, high)).1 = high;
        }
        // Sweep the visible graphemes and sorted secondary ranges together.
        // The primary caret alone anchors IME windows and suggestion popups.
        let at = offset + byte;
        let high = col.min(right) - ed.left;
        // Work in visible grapheme cells. Skip newline sentinels, hanging
        // indents and injected hints even when the symbol spans several rows.
        if let Some(r) = slice.symbol {
            if r.is_empty() && at == r.start {
                line.symbol.push((local, local));
            } else if !glyph.is_empty() && r.contains(&at) {
                if let Some(last) = line.symbol.last_mut()
                    && last.1 == local
                {
                    last.1 = high;
                } else {
                    line.symbol.push((local, high));
                }
            }
        }
        for (ranges, spans) in [(&mut find, &mut line.find), (&mut search, &mut line.search)] {
            while let Some(r) = ranges.first() {
                if r.start > at {
                    break;
                }
                if r.end <= at {
                    if r.is_empty() && at == r.start {
                        spans.push((local, local));
                    }
                    *ranges = &ranges[1..];
                    continue;
                }
                if let Some(last) = spans.last_mut()
                    && last.1 == local
                    && at > r.start
                {
                    last.1 = high;
                } else {
                    spans.push((local, high));
                }
                break;
            }
        }
        while let Some(r) = linked.first() {
            if r.start > at {
                break;
            }
            if r.is_empty() && r.start == at {
                // Keep insertion points visible while retyping an empty tag.
                line.linked.push((local, local));
            }
            if r.end <= at {
                linked = &linked[1..];
                continue;
            }
            let high = col.min(right) - ed.left;
            if let Some(last) = line.linked.last_mut()
                && last.1 == local
                && at > r.start
            {
                last.1 = high;
            } else {
                line.linked.push((local, high));
            }
            break;
        }
        if !glyph.is_empty()
            && let Some(usage) = occurrences.as_mut().and_then(|row| row.at(at))
        {
            let high = col.min(right) - ed.left;
            // Keep inlays outside the highlight even inside a range.
            if let Some(last) = line.occurrences.last_mut()
                && last.1 == local
                && last.2 == usage
            {
                last.1 = high;
            } else {
                line.occurrences.push((local, high, usage));
            }
        }
        while let Some(cursor) = extra.get(index) {
            let range = cursor.range();
            if range.start > at {
                break;
            }
            if focused
                && cursor.head == at
                && start >= ed.left
                && (!slice.continued || byte != 0 || on_row(at))
            {
                line.extra_carets.push(local);
            }
            if range.end <= at {
                index += 1;
                continue;
            }
            let high = col.min(right) - ed.left;
            if let Some(last) = line.extra_selections.last_mut()
                && last.1 == local
            {
                last.1 = high;
            } else {
                line.extra_selections.push((local, high));
            }
            break;
        }
        if glyph.is_empty() || start < ed.left || col > right {
            continue;
        }
        let active_link = width > 0
            && links.as_mut().is_some_and(|cursor| {
                cursor.paint(at..at + glyph.len(), local..col - ed.left, &mut line.links)
            });
        if glyph == "\t" || glyph == " " {
            continue;
        }
        while colors
            .peek()
            .is_some_and(|(range, _)| range.end <= at - slice.physical_start)
        {
            colors.next();
        }
        while semantic.first().is_some_and(|s| s.end <= at) {
            semantic = &semantic[1..];
        }
        let (mut class, mut ink) = if let Some(span) = semantic.first().filter(|s| s.start <= at) {
            (span.style, span.ink)
        } else {
            let class = colors.peek().map_or("tok-plain", |(_, class)| *class);
            (class, slice.palette.lexical(class))
        };
        // Separate wide graphemes so fallback fonts cannot shift later tokens.
        if glyph.len() == 1
            && b"()[]{}".contains(&glyph.as_bytes()[0])
            && let Some(depth) = slice.brackets.and_then(|b| b.color(at))
        {
            ink.fg = slice.palette.bracket(depth);
            class = if depth == usize::MAX {
                "dv-unpaired"
            } else {
                ["dv-gold", "dv-purple", "dv-aqua"][depth % 3]
            };
            if slice
                .pair
                .is_some_and(|(left, right)| left == at || right == at)
            {
                line.pairs.push(local);
            }
        }
        if active_link {
            class = "dv-link-active";
            ink.fg = slice.palette.link();
        }
        if slice.allow_selection
            && let Some(fg) = line.chrome.selected_text
            && (selected.contains(&at)
                || line
                    .extra_selections
                    .last()
                    .is_some_and(|&(a, b)| a <= local && local < b))
        {
            ink.fg = Some(fg);
        }
        if let Some(run) = line.runs.last_mut()
            && run.ink == ink
            && run.class == class
            && glyph.is_ascii()
            && run.value.is_ascii()
            && run.col + run.value.len() == local
        {
            run.value.push_str(glyph);
        } else {
            line.runs.push(Run {
                ink,
                col: local,
                class,
                value: glyph.into(),
            });
        }
    }
    line
}

/// A box drag keeps the virtual cell even beyond the last glyph of a short
/// line. The editor maps it to a separate grapheme boundary on every row.
pub fn column_point(ed: &Editor, x: f64, y: f64) -> (usize, usize) {
    let row = ed.top.saturating_add(((y - TOP) / LINE) as usize);
    let col = (ed.left as f64 + (x - GUTTER) / CELL).round() as usize;
    (row, col)
}

pub fn row_under(ed: &Editor, y: f64) -> usize {
    ed.top.saturating_add(((y - TOP) / LINE) as usize)
}

pub(crate) fn line_margin(x: f64) -> bool {
    (BREAK_MARGIN..58.).contains(&x)
}
pub(crate) fn fold_margin(x: f64) -> bool {
    (58.0..GUTTER).contains(&x)
}
pub(crate) fn break_margin(x: f64) -> bool {
    (0.0..BREAK_MARGIN).contains(&x)
}

/// Word and line selection use the glyph itself, including its right half.
pub(crate) fn selection_byte(doc: &Document, ed: &Editor, x: f64, y: f64) -> usize {
    hit_at(doc, ed, x, y, false)
}

/// Unlike hover, spaces count as source. Exclude injected text, virtual
/// indent, and the right-hand area that only clamps to the end of a row.
pub(crate) fn drop_point(
    doc: &Document,
    ed: &Editor,
    px: f64,
    py: f64,
) -> Option<(usize, usize, bool)> {
    if !px.is_finite() || !py.is_finite() || px < GUTTER || py < TOP || !ed.folds().current(doc) {
        return None;
    }
    let row = row_under(ed, py);
    if ed.zone_at(doc, row).is_some() || ed.lens_line(doc, row).is_some() {
        return None;
    }
    let Some(segment) = ed.screen_row(doc, row) else {
        let last = ed.row_count(doc).checked_sub(1)?;
        let end = ed.screen_row(doc, last)?.end;
        let anchor = if ed.zone_at(doc, last).is_some() {
            ed.row_at(doc, end)
        } else {
            last
        };
        return Some((end, anchor, false));
    };
    let cell = ed
        .left
        .checked_add(((px - GUTTER) / CELL).floor() as usize)?;
    let inside = cell >= segment.indent && selection_byte(doc, ed, px, py) < segment.end;
    if inside && glyph_hit(doc, ed, px, py).is_some_and(|g| g.label.is_some()) {
        return None;
    }
    if !segment.last && ed.wrap_rules().indicator && cell == ed.layout_key().0 {
        return None;
    }
    Some((hit(doc, ed, px, py), row, inside))
}

pub fn hit(doc: &Document, ed: &Editor, x: f64, y: f64) -> usize {
    hit_at(doc, ed, x, y, true)
}

fn hit_at(doc: &Document, ed: &Editor, x: f64, y: f64, nearest: bool) -> usize {
    let target = row_under(ed, y);
    let (offset, line, indent) = if ed.folds().current(doc) {
        let Some(segment) = ed.screen_row(doc, target) else {
            return ed
                .screen_row(doc, ed.row_count(doc).saturating_sub(1))
                .map_or(doc.text.len(), |last| last.end);
        };
        if ed.zone_at(doc, target).is_some() {
            // A selection crossing a zone stops at the adjacent source
            // boundary, independent of the horizontal position in it.
            return if ed.row_at(doc, segment.start) < target {
                segment.end
            } else {
                segment.start
            };
        }
        // Dragging from a source row through a lens stops at the boundary
        // before the declaration, regardless of the button under the pointer.
        if ed.lens_line(doc, target).is_some() {
            return segment.start;
        }
        (
            segment.start,
            &doc.text[segment.start..segment.end],
            segment.indent,
        )
    } else {
        let start = if target == 0 {
            0
        } else {
            doc.text
                .match_indices('\n')
                .nth(target - 1)
                .map_or(doc.text.len(), |(i, _)| i + 1)
        };
        (start, doc.text[start..].split('\n').next().unwrap_or(""), 0)
    };
    if x < GUTTER {
        return offset;
    }
    let point = (x - GUTTER) / CELL + ed.left as f64;
    let mut col = indent;
    let mut hints = ed
        .inlays(doc, offset, offset + line.len())
        .iter()
        .peekable();
    for (byte, glyph) in line.grapheme_indices(true) {
        if let Some(hint) = hints.next_if(|h| h.byte == offset + byte) {
            col += hint.cells();
        }
        let width = cells_with_tab(glyph, ed.indent_options().width());
        if point < col as f64 + width as f64 * if nearest { 0.5 } else { 1. } {
            return offset + byte;
        }
        col += width;
    }
    offset + line.len()
}

/// Map the icon margin to an actual source line. Unlike text selection,
/// clicking below EOF must never create a breakpoint on the final line.
pub fn break_hit(doc: &Document, ed: &mut Editor, x: f64, y: f64) -> Option<usize> {
    if !break_margin(x) || y < TOP {
        return None;
    }
    ed.resync(doc);
    let row = ed.top.saturating_add(((y - TOP) / LINE) as usize);
    if ed.zone_at(doc, row).is_some() || ed.lens_line(doc, row).is_some() {
        return None;
    }
    ed.screen_row(doc, row).map(|s| s.line + 1)
}

pub fn fold_hit(doc: &Document, ed: &mut Editor, x: f64, y: f64) -> bool {
    if !fold_margin(x) || y < TOP {
        return false;
    }
    ed.resync(doc);
    let row = ed.top.saturating_add(((y - TOP) / LINE) as usize);
    if ed.zone_at(doc, row).is_some() || ed.lens_line(doc, row).is_some() {
        return false;
    }
    let Some(segment) = ed.screen_row(doc, row) else {
        return false;
    };
    if !segment.first {
        return false;
    }
    let line = segment.line;
    ed.folds().marker(line).is_some() && ed.fold_at(doc, line, "fold")
}

// Hover identifies the glyph under the pointer, not its nearest caret boundary.
pub fn glyph_at(
    doc: &Document,
    ed: &Editor,
    px: f64,
    py: f64,
) -> Option<(usize, usize, usize, bool)> {
    let hit = glyph_hit(doc, ed, px, py)?;
    Some((
        hit.byte,
        hit.line,
        ed.folds().start(hit.line)?,
        hit.label.is_some(),
    ))
}

pub(crate) fn inlay_at(doc: &Document, ed: &Editor, x: f64, y: f64) -> Option<(u64, usize)> {
    if !ed.has_inlays(doc) {
        return None;
    }
    let (hint, cell) = glyph_hit(doc, ed, x, y)?.label?;
    hint.piece_at(cell).map(|part| (part.id, part.part))
}

struct GlyphHit<'a> {
    byte: usize,
    line: usize,
    label: Option<(&'a Inlay, usize)>,
}

fn glyph_hit<'a>(doc: &Document, ed: &'a Editor, px: f64, py: f64) -> Option<GlyphHit<'a>> {
    if !px.is_finite() || !py.is_finite() || px < GUTTER || py < TOP || !ed.folds().current(doc) {
        return None;
    }
    let row = row_under(ed, py);
    if ed.zone_at(doc, row).is_some() || ed.lens_line(doc, row).is_some() {
        return None;
    }
    let segment = ed.screen_row(doc, row)?;
    let cell = ed
        .left
        .checked_add(((px - GUTTER) / CELL).floor() as usize)?;
    let mut col = segment.indent;
    if cell < col {
        return None;
    }
    let mut hints = ed.inlays(doc, segment.start, segment.end).iter().peekable();
    let source = &doc.text[segment.start..segment.end];
    for (offset, g) in source.grapheme_indices(true).chain([(source.len(), "")]) {
        if g.is_empty() && !segment.last {
            break;
        }
        if let Some(h) = hints.next_if(|h| h.byte == segment.start + offset) {
            let origin = col;
            col += h.cells();
            if cell < col {
                let local = cell - origin;
                if cell + inline_points::CELLS >= col && ed.has_inline_slot(doc, h.byte) {
                    return None;
                }
                // A wide glyph clipped through its middle at the left edge
                // is not drawn. Its remaining half must not activate a link.
                if cell == ed.left && origin < ed.left {
                    let mut boundary = 0;
                    for glyph in h.label.graphemes(true) {
                        boundary += glyph.width();
                        if boundary >= local {
                            break;
                        }
                    }
                    if boundary > local {
                        return None;
                    }
                }
                return Some(GlyphHit {
                    byte: h.byte,
                    line: segment.line,
                    label: Some((h, local)),
                });
            }
        }
        col += cells_with_tab(g, ed.indent_options().width());
        if cell < col {
            return (!g.trim().is_empty()).then_some(GlyphHit {
                byte: segment.start + offset,
                line: segment.line,
                label: None,
            });
        }
    }
    None
}

pub fn rows(height: f64) -> usize {
    (((height - TOP) / LINE).floor() as usize).max(1)
}

pub const CSS: &str = r#"
.dv-viewport {
  position: relative; display: flex; flex-direction: column; flex-grow: 1;
  width: 100%; height: 100%; min-width: 0; min-height: 0;
  overflow: hidden; padding-top: 8px; background-color: var(--dv-editor-background,#15171c);
}
.dv-line { position: relative; width: 100%; height: 24px; flex-shrink: 0; }
.dv-lens { display:flex; align-items:center; gap:4px; min-width:0; height:24px; overflow:hidden; }
.dv-lens-item,.dv-lens-more { height:20px; min-width:0; flex-shrink:1; padding:0 5px; overflow:hidden; border-radius:4px; background:transparent; font:12px Consolas,"Segoe UI Symbol",monospace; color:var(--dv-editorCodeLens-foreground,#99b6d7); }
.dv-lens-label { min-width:0; white-space:nowrap; text-overflow:ellipsis; overflow:hidden; }
.dv-lens-divider { width:1px; height:11px; flex-shrink:0; background:var(--dv-editorWidget-border,#394458); }
.dv-lens-more { flex-shrink:0; background:var(--dv-badge-background,#222d3e); color:var(--dv-editorCodeLens-foreground,#afcfff); }
.dv-lens-item:hover,.dv-lens-item:focus,.dv-lens-more:hover,.dv-lens-more:focus { color:var(--dv-textLink-activeForeground,#e1efff); background:var(--dv-toolbar-hoverBackground,#283950); }
.dv-lens-item:disabled { cursor:default; background:transparent; color:var(--dv-disabledForeground,#848e9e); }
.dv-current { background-color: #1d2027; }
.dv-pinned { background-color:#1b202a; border-bottom:1px solid var(--dv-editorStickyScroll-border,#31394b); }
.dv-text.dv-gold { color:#e7c471; }
.dv-text.dv-purple { color:#d292df; }
.dv-text.dv-aqua { color:#75cbe5; }
.dv-text.dv-unpaired { color:#ff7585; }
.dv-pair { height:22px; background:#324257; border:1px solid var(--dv-editorBracketMatch-border,#8096af); border-radius:2px; }
.dv-guide { width:1px; height:24px; background:#303641; }
.dv-guide.active-guide {background:#53617b;}
.dv-field { height:20px; background:#253449; border-bottom:1px solid var(--dv-editor-snippetTabstopHighlightBorder,#56729c); }
.dv-field.focused-field {background:var(--dv-editor-snippetFinalTabstopHighlightBackground,#2b425b); border-bottom-color:var(--dv-editor-snippetFinalTabstopHighlightBorder,#8dbbff);}
.dv-inlay { display:block; height:18px; font:13px Consolas,monospace; line-height:18px; text-align:center; white-space:pre; overflow:hidden; color:#a0aec4; background:#252b36; border-radius:3px; }
.dv-inlay.hint-type { color:var(--dv-editorInlayHint-typeForeground,#8abbba); background:var(--dv-editorInlayHint-typeBackground,#212e34); }
.dv-inlay.hint-param { color:var(--dv-editorInlayHint-parameterForeground,#b1b9cf); background:var(--dv-editorInlayHint-parameterBackground,#272c37); }
.dv-inlay.hint-link { color:var(--dv-textLink-foreground,#9cc6ff); background:var(--dv-inputOption-activeBackground,#223040); border-bottom:1px solid var(--dv-inputOption-activeBorder,#779aca); }
.dv-inlay.hint-active { color:var(--dv-inputOption-activeForeground,#f1f6ff); background:var(--dv-inputOption-activeBackground,#36567d); border:1px solid var(--dv-inputOption-activeBorder,#98c3ff); }
.dv-link-line { height:21px; border-bottom:1px solid var(--dv-textLink-foreground,#8d9eb5); }
.dv-link-line.dv-link-active { border-bottom-color:var(--dv-editorLink-activeForeground,#92ccff); cursor:pointer; }
.dv-text.dv-link-active { color:var(--dv-editorLink-activeForeground,#92ccff); cursor:pointer; }
.dv-execution { background-color: #393425; }
.dv-point { width:12px; height:12px; border-radius:6px; background:var(--dv-debugIcon-breakpointForeground,#f26c76); }
.dv-run-target { width:9px; height:4px; border-radius:2px; background:var(--dv-debugIcon-startForeground,#53dfc2); }
.dv-change {width:3px;height:24px;}
.dv-coverage-count {height:18px;padding:0 3px;border-radius:3px;font:12px Consolas,monospace;line-height:18px;white-space:nowrap;}
.dv-added {background:#60bd88;}
.dv-changed {background:#639ce6;}
.dv-removed {background:#f2777b;width:7px;height:4px;}
.dv-point.dv-pending { background:transparent; border:2px solid var(--dv-debugIcon-breakpointUnverifiedForeground,#c87d88); }
.dv-point.dv-disabled { background:var(--dv-debugIcon-breakpointDisabledForeground,#596170); border:1px solid var(--dv-debugIcon-breakpointDisabledForeground,#a0afc4); }
.dv-point.dv-waiting { background:transparent; border:2px solid var(--dv-editorWarning-foreground,#edba69); border-radius:3px; }
.dv-inline-point { cursor:pointer; }
.dv-point.dv-candidate { background:var(--dv-inputValidation-errorBackground,#55303a); border:1px solid var(--dv-inputValidation-errorBorder,#bd6773); }
.dv-inline-point:hover { border:1px solid var(--dv-inputValidation-errorForeground,#ffd2c8); }
.dv-inline-point.dv-candidate:hover { background:var(--dv-debugIcon-breakpointForeground,#ed7d87); }
.dv-arrow { color:var(--dv-debugIcon-stackframeForeground,#ffd17a); font:11px "Segoe UI Symbol",sans-serif; line-height:24px; }
.dv-text, .dv-number { font-family: Consolas, monospace; line-height: 24px; white-space: pre; }
.dv-text { font-size: 16px; color: #d5d9e3; }
.dv-text.dv-italic {font-style:italic;}
.dv-text.dv-strike {text-decoration-line:line-through;}
.dv-text.dv-underline {text-decoration-line:underline;}
.dv-text.dv-underline.dv-strike {text-decoration-line:underline line-through;}
.dv-number { font-size: 14px; color: #748097; }
.dv-number.dv-stacked {line-height:12px;}
.dv-test-run,.dv-test-error {display:flex;align-items:center;justify-content:center;border:0;padding:0;margin:0;overflow:hidden;cursor:pointer;white-space:nowrap;border-radius:3px;}
.dv-test-run {background:transparent;font:13px "Segoe UI Symbol",sans-serif;}
.dv-test-run.small {font-size:10px;}
.dv-test-error {color:var(--dv-testing-iconFailed,#f48d8c);background:var(--dv-inputValidation-errorBackground,#482932);font:13px Consolas,monospace;}
.dv-test-run:hover,.dv-test-error:hover {background:var(--dv-toolbar-hoverBackground,#354152);}
.dv-test-run:focus-visible,.dv-test-error:focus-visible {outline:1px solid var(--dv-focusBorder,#9ec6ff);outline-offset:-1px;}
.dv-bright { color: #c1c9d9; }
.dv-number.dv-stopped { color: var(--dv-debugIcon-stackframeForeground,#ffd17a); }
.dv-fold { font-family: "Segoe UI Symbol", sans-serif; font-size: 10px; line-height: 24px; color: var(--dv-editorGutter-foldingControlForeground,#78849b); }
.dv-closed { color: var(--dv-editorInfo-foreground,#90b4ff); }
.dv-hint { font-family: Consolas, monospace; font-size: 13px; line-height: 18px; white-space: pre; color: var(--dv-editorInlayHint-foreground,#a5beee); background-color: var(--dv-editorInlayHint-background,#283247); border-radius: 3px; }
.dv-hint.dv-break-hint { background-color:var(--dv-inputValidation-errorBackground,#482932); color:var(--dv-inputValidation-errorForeground,#ffb2be); }
.dv-hint.dv-break-off { background-color:var(--dv-editorInlayHint-background,#343a46); color:var(--dv-editorInlayHint-foreground,#afbdd1); }
.dv-find-range { background-color:#263746; }
.dv-search-hit { background-color:#604929; border-bottom:1px solid var(--dv-editor-findMatchHighlightBorder,#d9a84d); }
.dv-selection { background-color: #335181; }
.dv-occurrence {height:22px; border-radius:2px; background:#303846; border-bottom:1px solid var(--dv-editor-wordHighlightTextBorder,#728197);}
.dv-occurrence.dv-read {background:#223d4a; border-bottom-color:var(--dv-editor-wordHighlightBorder,#65b9c5);}
.dv-occurrence.dv-write {background:#473824; border-bottom:2px solid var(--dv-editor-wordHighlightStrongBorder,#e6b467);}
.dv-linked {height:22px; border-radius:2px; background:#463051; border-bottom:2px solid var(--dv-editor-linkedEditingBorder,#ce90ec);}
.dv-symbol-flash {border:1px solid transparent;}
.dv-wrap-indicator { font:14px "Segoe UI Symbol",monospace; line-height:24px; color:var(--dv-editorWhitespace-foreground,#8092ae); }
.dv-drop { position:absolute; width:2px; height:22px; }
.dv-drop-dot { width:2px; height:2px; background-color:var(--dv-editorCursor-foreground,#bfd6ff); }
.dv-copy .dv-drop-dot { background-color:var(--dv-editorGutter-addedBackground,#76edc1); }
.dv-caret { width: 2px; height: 20px; background-color: #90b4ff; }
.dv-secondary { background-color: #bcd0ff; }
.dv-thumb { position: absolute; right: 2px; width: 6px; height: 0; background-color: #434b5b; border-radius: 3px; }
.tok-keyword { color: #c5a5ff; }
.tok-comment { color: #808ca2; }
.tok-string { color: #abd692; }
.tok-number { color: #ffb985; }
.tok-type { color: #7ed8c6; }
.tok-fn { color: #90b4ff; }
.tok-meta { color: #f7cc84; }
.tok-op { color: #a9b3c9; }
.tok-plain { color: #d5d9e3; }
.tok-parameter { color: #e2b38d; }
.tok-property { color: #abc8e8; }
.tok-constant { color: #ffbc8b; }
.tok-variable { color: #c8d4e5; }
.tok-macro { color: #d5a1e9; }
"#;

#[cfg(test)]
#[path = "viewport_zone_tests.rs"]
mod zone_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Tabs;
    use devet_editor::kernel::InlayPiece;

    fn piece(id: u64, part: usize, start: usize, end: usize, link: bool) -> InlayPiece {
        InlayPiece {
            id,
            part,
            start,
            end,
            link,
        }
    }

    fn label(byte: usize, text: &str, pieces: Vec<InlayPiece>) -> Inlay {
        Inlay {
            byte,
            label: text.into(),
            kind: 1,
            tooltip: String::new(),
            pieces,
        }
    }

    #[test]
    fn wrap_indicator_and_drop_marker_follow_visual_rows() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("wrap.txt".into(), "abcdefghij界klmnop".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.configure_wrap(
            doc,
            Some(10),
            devet_editor::kernel::WrapRules {
                fixed: true,
                indicator: true,
                ..Default::default()
            },
        );
        v.render(doc, &mut ed, 640., 340., true, true, false);
        let lines = v.lines.get_untracked();
        assert_eq!(lines[0].wrap_indicator, Some(10));
        assert_eq!(lines[1].wrap_indicator, None);
        assert_eq!(drop_point(doc, &ed, x(10) + 1., TOP + 2.), None);
        assert_eq!(
            drop_point(doc, &ed, x(0) + 1., TOP + LINE + 2.),
            Some((10, 1, true))
        );
        assert_eq!(
            drop_point(doc, &ed, x(1) + 1., TOP + LINE + 2.),
            Some((13, 1, true))
        );
        assert_eq!(
            drop_point(doc, &ed, x(8) + 1., TOP + LINE + 2.),
            Some((19, 1, false))
        );
        v.drop_marker(Some((1, 2, true)));
        assert_eq!(v.drop_target.get_untracked(), Some((1, 2, true)));
        v.clear();
        assert_eq!(v.drop_target.get_untracked(), None);
    }

    #[test]
    fn find_ranges_follow_wide_glyphs_and_newlines_independently_of_carets() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("wide.txt".into(), "a中b c\ndef".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        v.render_scoped(
            doc,
            &mut ed,
            640.,
            340.,
            true,
            false,
            false,
            &[1..4, 6..10],
            &[1..4, 9..10],
        );
        let lines = v.lines.get_untracked();
        assert_eq!(lines[0].search, [(1, 3)]);
        assert_eq!(lines[0].find, [(1, 3), (5, 7)]);
        assert_eq!(lines[1].find, [(0, 2)]);
        assert!(lines[0].selection.is_none());
        v.render(doc, &mut ed, 640., 340., true, true, false);
        assert!(v.lines.get_untracked().iter().all(|l| l.find.is_empty()));
    }

    #[test]
    fn lens_rows_keep_source_hits_decorations_and_carets_on_the_declaration() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open(
            "file.rs".into(),
            "fn f() {\n    let x = 1;\n    let y = 2;\n}\nend".into(),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![label(
                3,
                "a",
                vec![piece(17, 0, 0, 1, true)],
            )])),
        );
        ed.set_lens_lines(doc, Some(Arc::new(vec![0, 1])));
        ed.set_head(2, false);
        v.lenses(Some(Arc::new(LensGroups::from([(
            0,
            vec![LensItem {
                id: 7,
                title: "3 references".into(),
                enabled: true,
            }],
        )]))));
        v.debug_marks(&[1], &[1], &[], &[], Some(1), None, true);
        v.render(doc, &mut ed, 640., 340., true, true, false);
        let lines = v.lines.get_untracked();
        assert!(lines[0].lens.is_some() && lines[2].lens.is_some());
        assert!(lines[0].runs.is_empty() && lines[0].hints.is_empty());
        assert_eq!(lines[0].debug, LineDebug::default());
        assert_eq!(lines[0].fold, None);
        assert_eq!(lines[1].number, 1);
        assert!(lines[1].debug.point && lines[1].debug.current);
        assert!(lines[1].runs.iter().any(|r| r.class == "tok-keyword"));
        assert_eq!(v.caret(), Some((x(2), TOP + LINE)));
        assert!(!v.is_lens(TOP - 1.) && v.is_lens(TOP) && !v.is_lens(TOP + LINE));
        assert!(!v.is_lens(f64::NAN));
        assert_eq!(break_hit(doc, &mut ed, 10., TOP), None);
        assert_eq!(break_hit(doc, &mut ed, 10., TOP + LINE), Some(1));
        assert_eq!(glyph_at(doc, &ed, x(1), TOP), None);
        assert_eq!(inlay_at(doc, &ed, x(3), TOP), None);
        assert_eq!(inlay_at(doc, &ed, x(3), TOP + LINE), Some((17, 0)));
        assert_eq!(selection_byte(doc, &ed, x(8), TOP), 0);
        assert!(!fold_hit(doc, &mut ed, 66., TOP));
        assert!(fold_hit(doc, &mut ed, 66., TOP + LINE));
        v.render(doc, &mut ed, 640., 340., false, true, false);
        assert!(v.is_lens(TOP) && !v.is_lens(TOP + LINE * 2.));
        v.clear();
        assert!(!v.is_lens(TOP));
        assert!(v.lenses.get_untracked().is_none());
    }

    #[test]
    fn sticky_header_wins_over_a_lens_in_the_same_slot() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open(
            "file.rs".into(),
            format!(
                "mod m {{\n    fn f() {{\n{}    }}\n}}",
                "        call();\n".repeat(20)
            ),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_lens_lines(doc, Some(Arc::new(vec![1])));
        ed.top = 1;
        v.render(doc, &mut ed, 640., 240., false, true, false);
        assert_eq!(v.pinned(TOP), Some(0));
        assert!(!v.is_lens(TOP));
        assert_eq!(v.gutter_line(8., TOP), Some(1));
        assert_eq!(v.gutter_line(50., TOP), Some(1));
        v.scopes(false, None);
        v.render(doc, &mut ed, 640., 240., false, true, false);
        assert!(v.is_lens(TOP));
        assert_eq!(v.gutter_line(8., TOP), None);
        assert_eq!(v.gutter_line(50., TOP + LINE), Some(2));
        assert_eq!(v.pinned(TOP), None);
        assert_eq!(v.lines.get_untracked()[1].number, 2);
    }

    #[test]
    fn inlay_hits_and_emphasis_follow_graphemes_and_scrolled_cells() {
        let app = glory::App::memory();
        let view = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("labels.rs".into(), "\t界y".into());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        ed.resync(doc);
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![
                label(4, " p", vec![piece(8, 0, 1, 2, false)]),
                label(
                    4,
                    "界e\u{301} ",
                    vec![piece(9, 3, 0, 2, true), piece(9, 4, 2, 3, false)],
                ),
            ])),
        );
        view.active_inlay(Some((9, 4)));
        view.render(doc, &mut ed, 720., 250., true, true, false);
        let y = TOP + 12.;
        for (col, target) in [
            (5, None),
            (6, None),
            (7, Some((8, 0))),
            (8, Some((9, 3))),
            (9, Some((9, 3))),
            (10, Some((9, 4))),
            (11, None),
            (12, None),
        ] {
            assert_eq!(
                inlay_at(doc, &ed, x(col) + CELL * 0.75, y),
                target,
                "cell {col}"
            );
        }
        assert_eq!(glyph_at(doc, &ed, x(6), y), Some((4, 0, 0, true)));
        assert_eq!(glyph_at(doc, &ed, x(12), y), Some((4, 0, 0, false)));
        let lines = view.lines.get_untracked();
        let runs = &lines[0].hints;
        assert!(
            runs.iter()
                .any(|r| r.link && r.part == Some((9, 3)) && r.cells == 2 && !r.active)
        );
        let active: Vec<_> = runs.iter().filter(|r| r.active).collect();
        assert_eq!(active.len(), 1);
        assert_eq!((active[0].col, active[0].label.as_str()), (10, "e\u{301}"));
        ed.left = 9;
        view.active_inlay(None);
        view.render(doc, &mut ed, 720., 250., false, false, false);
        assert!(inlay_at(doc, &ed, x(0), y).is_none());
        assert_eq!(inlay_at(doc, &ed, x(1), y), Some((9, 4)));
        let lines = view.lines.get_untracked();
        assert_eq!(lines[0].hints[0].col, 1);
        assert!(lines[0].hints.iter().all(|r| !r.active));
        ed.insert(doc, "new");
        assert!(inlay_at(doc, &ed, x(1), y).is_none());
    }

    #[test]
    fn inlay_pieces_are_view_local_at_a_soft_wrap_and_clipped_ellipsis() {
        let app = glory::App::memory();
        let first = Viewport::new(app.scope());
        let peer = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("labels.rs".into(), "abcdefghij".into());
        let doc = tabs.current().unwrap();
        let mut narrow = Editor::default();
        let mut wide = Editor::default();
        let hints = Arc::new(vec![label(
            8,
            "abcdefg",
            vec![piece(11, 0, 0, 3, false), piece(11, 1, 3, 7, true)],
        )]);
        narrow.set_wrap(doc, Some(10));
        narrow.set_inlays(doc, Some(hints.clone()));
        wide.set_inlays(doc, Some(hints));
        first.active_inlay(Some((11, 1)));
        first.render(doc, &mut narrow, x(10) + 12.5, 240., false, true, false);
        peer.render(doc, &mut wide, 800., 240., false, false, false);
        let y = TOP + 12.;
        assert_eq!(inlay_at(doc, &narrow, x(8), y), None);
        assert_eq!(inlay_at(doc, &narrow, x(0), y + LINE), Some((11, 0)));
        assert_eq!(inlay_at(doc, &narrow, x(3), y + LINE), Some((11, 1)));
        assert_eq!(inlay_at(doc, &narrow, x(4), y + LINE), None);
        assert_eq!(inlay_at(doc, &wide, x(12), y), Some((11, 1)));
        assert_eq!(inlay_at(doc, &wide, x(15), y), None);
        let lines = first.lines.get_untracked();
        assert_eq!(lines[1].hints[1].label, "d");
        assert!(lines[1].hints[1].active && lines[1].hints[1].link);
        assert_eq!(lines[1].hints[2].label, "…");
        assert!(lines[1].hints[2].part.is_none());
        assert!(
            peer.lines.get_untracked()[0]
                .hints
                .iter()
                .all(|r| !r.active)
        );
    }

    #[test]
    fn trailing_pieces_hit_only_their_visible_folded_row() {
        let mut tabs = Tabs::default();
        tabs.open("labels.rs".into(), "fn f() {\n  x\n}\nend".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.resync(doc);
        let end = doc.text.len();
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![
                label(
                    doc.text.find('x').unwrap(),
                    "w",
                    vec![piece(1, 0, 0, 1, true)],
                ),
                label(end, "z", vec![piece(2, 0, 0, 1, true)]),
            ])),
        );
        let y = TOP + LINE + 12.;
        assert_eq!(inlay_at(doc, &ed, x(2), y), Some((1, 0)));
        assert!(ed.fold_at(doc, 0, "fold"));
        let row = ed.row_at(doc, end);
        assert_eq!(inlay_at(doc, &ed, x(2), y), None);
        assert_eq!(
            inlay_at(doc, &ed, x(3), TOP + LINE * row as f64 + 12.),
            Some((2, 0))
        );
        assert_eq!(inlay_at(doc, &ed, x(3), y + LINE * 4.), None);
        assert_eq!(inlay_at(doc, &ed, GUTTER - 1., y), None);
    }

    #[test]
    fn headers_only_cover_scrolled_rows_and_reveal_keeps_the_caret_visible() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open(
            "file.rs".into(),
            format!(
                "mod m {{\n    fn foo() {{\n{}    }}\n}}\n",
                "        call();\n".repeat(36)
            ),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.jump(doc, 10, 9, false);
        ed.top = 9;
        v.render(doc, &mut ed, 640., 300., false, true, false);
        let lines = v.lines.get_untracked();
        assert_eq!(
            lines.iter().take(3).map(|l| l.number).collect::<Vec<_>>(),
            [1, 2, 12]
        );
        assert_eq!(v.pinned(TOP + LINE), Some(1));
        assert_eq!(v.caret(), None);
        assert_eq!(ed.top, 9);
        v.render(doc, &mut ed, 640., 300., true, true, false);
        assert_eq!(ed.top, 7);
        assert_eq!(v.caret(), Some((x(8), TOP + LINE * 2.)));
        v.scopes(false, None);
        v.render(doc, &mut ed, 640., 300., false, true, false);
        assert_eq!(v.deepest_header(), None);
        assert_eq!(v.lines.get_untracked()[0].number, 8);
        assert_eq!(ed.cursor(doc), (10, 9));
    }

    #[test]
    fn word_press_targets_the_glyph_instead_of_rounding_to_the_next_word() {
        let mut tabs = Tabs::default();
        tabs.open("x.txt".into(), "界.foo".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.resync(doc);
        assert_eq!(hit(doc, &ed, x(1) + 0.8 * CELL, TOP), 3);
        assert_eq!(selection_byte(doc, &ed, x(1) + 0.8 * CELL, TOP), 0);
    }

    #[test]
    fn display_only_labels_move_diagnostics_and_hits_together() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("hint.rs".into(), "abcdefghij\nnext".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_wrap(doc, Some(10));
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![crate::kernel::Inlay {
                byte: 3,
                label: "arg:".into(),
                kind: 2,
                tooltip: "parameter".into(),
                pieces: vec![],
            }])),
        );
        ed.set_head(3, false);
        v.highlights(Some(Arc::new(occurrences::Highlights {
            id: doc.id,
            revision: doc.revision,
            source: occurrences::Source::Provider(vec![
                occurrences::Span {
                    bytes: 1..9,
                    usage: Usage::Read,
                },
                occurrences::Span {
                    bytes: 11..15,
                    usage: Usage::Write,
                },
            ]),
        })));
        v.mark(&[Diagnostic {
            line: 1,
            column: 4,
            end_line: 1,
            end_column: 6,
            severity: 1,
            message: "bad".into(),
            source: "test".into(),
        }]);
        v.render(doc, &mut ed, x(10) + 12.5, 300., true, true, false);
        let lines = v.lines.get_untracked();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].caret, Some(7));
        assert_eq!(
            lines[0].hints,
            [HintRun {
                col: 3,
                cells: 4,
                kind: 2,
                label: "arg:".into(),
                part: None,
                link: false,
                active: false
            }]
        );
        assert_eq!(lines[0].marks, [(7, 9, 1)]);
        assert_eq!(
            lines[0].occurrences,
            [(1, 3, Usage::Read), (7, 10, Usage::Read)]
        );
        assert_eq!(lines[1].occurrences, [(0, 3, Usage::Read)]);
        assert_eq!(lines[2].occurrences, [(0, 4, Usage::Write)]);
        assert_eq!(glyph_at(doc, &ed, x(5), TOP), Some((3, 0, 0, true)));
        assert_eq!(hit(doc, &ed, x(5), TOP), 3);
        assert_eq!(hit(doc, &ed, x(1), TOP + LINE), 7);
        assert!(!doc.dirty());
    }

    #[test]
    fn fallback_tracks_wrapping_horizontal_scroll_and_stale_document_versions() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("letters.txt".into(), "abcdefghijkl abcdefghijkl_".into());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        let width = x(10) + 12.5;
        v.highlights(Some(Arc::new(occurrences::Highlights {
            id: doc.id,
            revision: doc.revision,
            source: occurrences::Source::Word("abcdefghijkl".into()),
        })));
        ed.set_wrap(doc, Some(10));
        v.render(doc, &mut ed, width, 300., false, false, false);
        let lines = v.lines.get_untracked();
        assert_eq!(lines[0].occurrences, [(0, 10, Usage::Text)]);
        assert_eq!(lines[1].occurrences, [(0, 2, Usage::Text)]);
        assert!(lines[2..].iter().all(|row| row.occurrences.is_empty()));
        ed.set_wrap(doc, None);
        ed.left = 6;
        v.render(doc, &mut ed, width, 300., false, false, false);
        assert_eq!(
            v.lines.get_untracked()[0].occurrences,
            [(0, 6, Usage::Text)]
        );
        ed.insert(doc, "!");
        v.render(doc, &mut ed, width, 300., false, false, false);
        assert!(v.lines.get_untracked()[0].occurrences.is_empty());
    }

    #[test]
    fn symbol_projection_splits_at_inlays_and_soft_wraps_and_skips_newlines() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("hint.rs".into(), "abcdefghij\nnext".into());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        ed.set_wrap(doc, Some(10));
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![Inlay {
                byte: 3,
                label: "arg:".into(),
                kind: 2,
                tooltip: String::new(),
                pieces: vec![],
            }])),
        );
        v.symbol_mark(Some(SymbolMark {
            doc: doc.id,
            revision: doc.revision,
            bytes: 1..13,
        }));
        let width = x(10) + 12.5;
        v.render(doc, &mut ed, width, 300., false, false, false);
        assert_eq!(
            v.painted_symbol(),
            [(1, 1, 3), (1, 7, 10), (1, 0, 4), (2, 0, 2)]
        );
        ed.set_inlays(doc, None);
        ed.set_wrap(doc, None);
        ed.left = 6;
        v.render(doc, &mut ed, width, 300., false, false, false);
        assert_eq!(v.painted_symbol(), [(1, 0, 4)]);
        ed.left = 0;
        ed.insert(doc, "!");
        v.render(doc, &mut ed, width, 300., false, false, false);
        assert!(v.painted_symbol().is_empty());
    }

    #[test]
    fn linked_tags_clip_around_hints_and_keep_empty_insertion_points() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("card.html".into(), "<card>\n</card>".into());
        let doc = tabs.docs.first_mut().unwrap();
        let mut ed = Editor::default();
        ed.jump(doc, 1, 2, false);
        ed.begin_linked_tags(doc).unwrap();
        ed.set_inlays(
            doc,
            Some(Arc::new(vec![Inlay {
                byte: 3,
                label: "arg:".into(),
                kind: 2,
                tooltip: String::new(),
                pieces: vec![],
            }])),
        );
        v.render(doc, &mut ed, 720., 250., true, true, false);
        let lines = v.lines.get_untracked();
        assert_eq!(lines[0].linked, [(1, 3), (7, 9)]);
        assert_eq!(lines[1].linked, [(2, 6)]);
        ed.set_inlays(doc, None);
        ed.left = 3;
        v.render(doc, &mut ed, 720., 250., false, true, false);
        assert_eq!(v.lines.get_untracked()[0].linked, [(0, 2)]);
        ed.set_head(5, true);
        ed.insert(doc, "");
        ed.left = 0;
        v.render(doc, &mut ed, 720., 250., true, true, false);
        assert_eq!(doc.text, "<>\n</>");
        assert_eq!(v.lines.get_untracked()[0].linked, [(1, 1)]);
        assert_eq!(v.lines.get_untracked()[1].linked, [(2, 2)]);
    }

    #[test]
    fn bracket_pairs_guides_and_active_fields_share_the_viewport() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("pair.rs".into(), "fn f() {\n    call([1]);\n}\n".into());
        let doc = &mut tabs.docs[0];
        let mut ed = Editor::default();
        ed.set_head(doc.text.find('[').unwrap(), false);
        v.render(doc, &mut ed, 700., 300., true, true, false);
        let lines = v.lines.get_untracked();
        assert_eq!(lines[1].pairs, [9, 11]);
        assert_eq!(lines[1].guides, [(0, true)]);
        assert!(
            lines[1]
                .runs
                .iter()
                .any(|r| r.class == "dv-aqua" && r.value == "[")
        );
        ed.set_head(doc.text.len(), false);
        ed.insert_snippet(doc, "${1:name} $1$0").unwrap();
        v.render(doc, &mut ed, 700., 300., true, true, false);
        let lines = v.lines.get_untracked();
        assert!(lines[3].fields.contains(&(0, 4, true)) && lines[3].fields.contains(&(5, 9, true)));
    }

    #[test]
    fn split_views_agree_on_offscreen_comment_after_edit_and_undo() {
        let app = glory::App::memory();
        let views = [Viewport::new(app.scope()), Viewport::new(app.scope())];
        let mut tabs = Tabs::default();
        tabs.open(
            "split.rs".into(),
            format!(
                "/*\n{}hidden(31415)\n*/\nfn awake() {{}}\n{}",
                "line\n".repeat(64),
                "tail\n".repeat(30)
            ),
        );
        let doc = &mut tabs.docs[0];
        let mut editors = [Editor::default(), Editor::default()];
        for phase in 0..3 {
            if phase == 1 {
                editors[0].replace_and_select(doc, 0..2, "//".into(), 0..0);
            }
            if phase == 2 {
                editors[0].undo(doc);
            }
            for (i, ed) in editors.iter_mut().enumerate() {
                ed.resync(doc);
                if i == 1 {
                    ed.set_wrap(doc, Some(8));
                }
                ed.top = ed.row_at(doc, doc.text.find("hidden").unwrap());
                crate::ui::set(views[i].sticky, false);
                let width = if i == 1 { x(8) + 12.5 } else { 700. };
                views[i].render(doc, ed, width, 300., false, false, false);
                let lines = views[i].lines.get_untracked();
                let probe: Vec<_> = lines
                    .iter()
                    .filter(|l| l.number == 66)
                    .flat_map(|l| &l.runs)
                    .collect();
                assert!(!probe.is_empty());
                assert_eq!(lines.iter().filter(|l| l.number == 66).count(), i + 1);
                assert_eq!(probe.iter().all(|r| r.class == "tok-comment"), phase != 1);
                assert_eq!(
                    probe.iter().map(|r| r.value.as_str()).collect::<String>(),
                    "hidden(31415)"
                );
                assert!(
                    lines
                        .iter()
                        .any(|l| l.number == 68 && l.runs.iter().any(|r| r.class == "tok-keyword"))
                );
            }
        }
    }

    #[test]
    fn wrapped_rows_share_semantic_tokens_and_preserve_source_locations() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        tabs.open("wrap.rs".into(), "abcdefghijKLMNOPQRST\nnext".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        let width = x(10) + 12.5;
        ed.set_wrap(doc, Some(10));
        ed.set_head(10, false);
        v.mark(&[Diagnostic {
            line: 1,
            column: 9,
            end_line: 1,
            end_column: 14,
            severity: 2,
            message: "warn".into(),
            source: "test".into(),
        }]);
        v.semantics(Some(Arc::new(vec![SemanticSpan {
            start: 8,
            end: 13,
            style: "tok-property",
            ink: Default::default(),
        }])));
        v.debug_marks(&[1], &[1], &[], &[], Some(1), None, true);
        v.render(doc, &mut ed, width, 300., true, true, true);
        let lines = v.lines.get_untracked();
        assert_eq!(lines.len(), 3);
        assert!(lines[0].debug.point && !lines[1].debug.point && lines[1].debug.current);
        assert_eq!(v.gutter_line(8., TOP + LINE), Some(1));
        assert_eq!(v.gutter_line(50., TOP + LINE * 2.), Some(2));
        for (x, y) in [
            (8., TOP + LINE * 3.),
            (8., TOP - 1.),
            (-1., TOP),
            (58., TOP),
            (GUTTER, TOP),
            (8., f64::NAN),
            (f64::INFINITY, TOP),
        ] {
            assert_eq!(v.gutter_line(x, y), None);
        }
        assert_eq!(lines[0].marks, [(8, 10, 2)]);
        assert_eq!(lines[1].marks, [(0, 3, 2)]);
        assert_eq!(lines[0].runs.last().unwrap().class, "tok-property");
        assert_eq!(lines[1].runs[0].value, "KLM");
        assert_eq!(lines[1].runs[0].class, "tok-property");
        assert_eq!(lines[1].caret, Some(0));
        assert_eq!(lines[0].caret, None);
        assert_eq!(v.caret(), Some((x(0), TOP + LINE)));
        assert_eq!(hit(doc, &ed, x(3), TOP + LINE), 13);
        assert_eq!(
            glyph_at(doc, &ed, x(3) + CELL * 0.75, TOP + LINE),
            Some((13, 0, 0, false))
        );
        assert_eq!(break_hit(doc, &mut ed, 12., TOP + LINE), Some(1));
        ed.set_head_on_row(doc, 10, 0, false);
        v.semantics(None);
        v.render(doc, &mut ed, width, 300., true, true, true);
        assert_eq!(v.caret(), Some((x(10), TOP)));
        assert!(
            v.lines
                .get_untracked()
                .iter()
                .flat_map(|l| &l.runs)
                .all(|r| r.class != "tok-property")
        );
        assert!(!v.map_at(width, width - 5.));
    }

    #[test]
    fn wrapped_tabs_unicode_and_combining_marks_keep_one_caret() {
        let app = glory::App::memory();
        let v = Viewport::new(app.scope());
        let mut tabs = Tabs::default();
        let source = "\t界e\u{301} 😀abcdef 猫界\n";
        tabs.open("wrap.rs".into(), source.into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_wrap(doc, Some(10));
        for (byte, _) in doc
            .text
            .grapheme_indices(true)
            .chain([(doc.text.len(), "")])
        {
            ed.set_head(byte, false);
            v.render(doc, &mut ed, x(10) + 12.5, 300., true, true, false);
            let (cx, cy) = v.caret().unwrap();
            assert_eq!(hit(doc, &ed, cx, cy), byte);
            assert_eq!(
                v.lines
                    .get_untracked()
                    .iter()
                    .filter(|l| l.caret.is_some())
                    .count(),
                1
            );
        }
        assert_eq!(doc.disk_text(), source);
    }

    #[test]
    fn breakpoint_margin_uses_folded_rows_and_ignores_empty_space() {
        let mut tabs = Tabs::default();
        tabs.open(
            "test.rs".into(),
            "start\nfn f() {\n  a\n  b\n}\ntail".into(),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.top = 1;
        assert!(fold_hit(doc, &mut ed, 66., TOP));
        assert_eq!(break_hit(doc, &mut ed, 8., TOP), Some(2));
        assert_eq!(break_hit(doc, &mut ed, 8., TOP + LINE), Some(5));
        assert_eq!(break_hit(doc, &mut ed, 8., TOP + 3. * LINE), None);
        assert_eq!(break_hit(doc, &mut ed, 66., TOP), None);
        assert_eq!(break_hit(doc, &mut ed, 8., TOP - 1.), None);
    }

    #[test]
    fn waiting_points_have_a_distinct_marker_before_and_during_debugging() {
        let app = glory::App::memory();
        let vp = Viewport::new(app.scope());
        for live in [false, true] {
            vp.debug_marks(&[2, 3, 4], &[2], &[3], &[4, 3, 2], None, Some(4), live);
            let marks = vp.debug.get_untracked();
            // A previous verification can still be in flight after relinking.
            assert!(marks.line(2, 0).waiting);
            assert!(marks.line(3, 0).disabled && !marks.line(3, 0).waiting);
            let target = marks.line(4, 0);
            assert!(target.target && target.waiting && !target.pending);
        }
        vp.debug_marks(&[4], &[], &[], &[], None, None, true);
        let armed = vp.debug.get_untracked().line(4, 0);
        assert!(armed.pending && !armed.waiting);
    }

    #[test]
    fn folded_debug_markers_do_not_replace_header_breakpoints() {
        let app = glory::App::memory();
        let left = Viewport::new(app.scope());
        let right = Viewport::new(app.scope());
        left.debug_marks(&[4, 2, 3, 2], &[2], &[4], &[], Some(4), Some(3), true);
        let marks = left.debug.get_untracked();
        assert_eq!(
            marks.line(2, 2),
            LineDebug {
                point: true,
                disabled: false,
                waiting: false,
                target: true,
                current: true,
                pending: false,
                hidden_points: 2,
                hidden_disabled: 1,
            }
        );
        assert!(marks.line(3, 0).pending);
        assert!(marks.line(4, 0).disabled && !marks.line(4, 0).pending);
        left.debug_marks(&[2], &[2], &[2], &[], None, Some(2), true);
        let line = left.debug.get_untracked().line(2, 0);
        assert!(line.point && line.disabled && line.target && !line.pending);
        assert_eq!(right.debug.get_untracked().line(2, 2), LineDebug::default());
        left.clear();
        assert_eq!(left.debug.get_untracked().line(2, 2), LineDebug::default());
    }

    #[test]
    fn gutter_toggle_and_hit_use_the_same_physical_lines() {
        let mut tabs = Tabs::default();
        tabs.open(
            "sample.rs".into(),
            "start\nfn f() {\n  a\n  b\n}\ntail".into(),
        );
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.top = 1;
        assert!(!fold_hit(doc, &mut ed, 52., TOP));
        assert!(fold_hit(doc, &mut ed, 66., TOP + 8.));
        assert_eq!(ed.folds().marker(1), Some(2));
        assert_eq!(hit(doc, &ed, x(0), TOP + LINE), doc.text.find('}').unwrap());
        assert_eq!(
            hit(doc, &ed, x(2), TOP + LINE * 2.),
            doc.text.find("tail").unwrap() + 2
        );
        assert!(!fold_hit(doc, &mut ed, 66., TOP + LINE));
        assert!(fold_hit(doc, &mut ed, 66., TOP));
        assert_eq!(
            hit(doc, &ed, x(2), TOP + LINE),
            doc.text.find("  a").unwrap() + 2
        );
    }

    #[test]
    fn hit_respects_display_width_and_clusters() {
        let mut tabs = Tabs::default();
        tabs.open("sample.rs".into(), "A\t界e\u{301}\nshort\n".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        assert_eq!(hit(doc, &ed, x(2), TOP), 1);
        assert_eq!(hit(doc, &ed, x(5), TOP), 2);
        assert_eq!(hit(doc, &ed, x(7), TOP), "A\t界".len());
        assert_eq!(hit(doc, &ed, x(8), TOP), "A\t界e\u{301}".len());
        ed.left = 5;
        assert_eq!(hit(doc, &ed, x(2), TOP), "A\t界".len());
        ed.head = doc.text.len();
        ed.top = 1;
        assert_eq!(hit(doc, &ed, 0., TOP), "A\t界e\u{301}\n".len());
        assert_eq!(hit(doc, &ed, x(0), TOP + LINE), doc.text.len());
        assert_eq!(hit(doc, &ed, x(4), 500.), doc.text.len());
    }

    #[test]
    fn column_drag_keeps_virtual_columns_and_scroll_offsets() {
        let mut ed = Editor::default();
        ed.top = 11;
        ed.left = 3;
        assert_eq!(column_point(&ed, x(5), TOP + LINE * 2.), (13, 8));
        assert_eq!(column_point(&ed, x(5) + CELL * 0.6, TOP), (11, 9));
        assert_eq!(column_point(&ed, GUTTER - CELL, -1.), (11, 2));
    }

    #[test]
    fn secondary_selection_clips_independently_of_primary_and_ime() {
        let mut tabs = Tabs::default();
        tabs.open("x.rs".into(), "猫 x x x".into());
        let doc = tabs.current().unwrap();
        let mut ed = Editor::default();
        ed.set_head("猫 x ".len(), false);
        ed.select_occurrences(doc, true).unwrap();
        ed.left = 2;
        let line = visible_line(&doc.text, "Rust", 0, 1, &ed, 6, true);
        assert_eq!(line.caret, Some(4));
        assert_eq!(line.selection, Some((3, 4)));
        assert_eq!(line.extra_carets, [2]);
        assert_eq!(line.extra_selections, [(1, 2), (5, 6)]);
        let inactive = visible_line(&doc.text, "Rust", 0, 1, &ed, 6, false);
        assert!(inactive.caret.is_none() && inactive.extra_carets.is_empty());
        assert_eq!(line.extra_selections, inactive.extra_selections);
    }

    #[test]
    fn selection_and_caret_are_clipped_to_the_visible_columns() {
        let mut ed = Editor::default();
        ed.left = 4;
        ed.head = 4;
        let line = visible_line("\tfoo", "Rust", 0, 1, &ed, 5, true);
        assert_eq!(line.caret, Some(3));
        assert_eq!(line.selection, Some((0, 3)));
        assert_eq!(line.runs[0].value, "foo");
        let line = visible_line("\tfoo", "Rust", 0, 1, &ed, 2, true);
        assert_eq!(line.caret, None);
        assert_eq!(line.selection, Some((0, 2)));
        assert_eq!(line.runs[0].value, "fo");
        ed.left = 0;
        assert_eq!(
            visible_line("", "Rust", 2, 2, &ed, 4, true).selection,
            Some((0, 1))
        );
    }

    #[test]
    fn reveal_scrolls_only_when_needed() {
        assert_eq!(rows(TOP + LINE * 3.), 3);
        assert_eq!(rows(0.), 1);
        assert_eq!(reveal_offset(5, 4, 3), 4);
        assert_eq!(reveal_offset(5, 7, 3), 5);
        assert_eq!(reveal_offset(5, 8, 3), 6);
    }
}
