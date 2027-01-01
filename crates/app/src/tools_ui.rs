//! Native popup and bottom panel. One keyed row per visible terminal line.
use super::*;
use crate::terminal::{
    Buffer, Frame, Hit, Point, Span,
    links::{Link, View as LinkView},
    selection::{Anchor, Kind, Range as SelectionRange},
    sticky_scroll::StickyScroll,
    theme::Palette,
};
use crate::terminal_font::Font;
use crate::terminal_metrics::{HorizontalView, Metrics};
use crate::terminal_style::TabStyle;
use glory::render::Rect;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

#[path = "problem_ui.rs"]
mod problem_ui;
pub use problem_ui::ProblemUi;
#[path = "terminal_guidance_ui.rs"]
mod guidance_ui;
pub(crate) use guidance_ui::{HintHit, InitialHint};
#[path = "terminal_cursor_ui.rs"]
mod cursor_ui;
#[path = "terminal_decorations_ui.rs"]
mod decorations_ui;
#[cfg(test)]
#[path = "terminal_font_paint_tests.rs"]
mod font_paint_tests;
#[cfg(test)]
#[path = "terminal_powerline_paint_tests.rs"]
mod powerline_paint_tests;
#[path = "terminal_powerline_ui.rs"]
mod powerline_ui;
#[path = "terminal_rendition_ui.rs"]
mod rendition_ui;
#[path = "terminal_slider_ui.rs"]
mod slider_ui;
#[path = "terminal_sticky_ui.rs"]
mod sticky_ui;
#[path = "terminal_width_ui.rs"]
mod width_ui;

#[cfg(test)]
const CW: f64 = if cfg!(target_os = "macos") { 12. } else { 14. } * 1126. / 2048.;
#[cfg(test)]
const RH: f64 = if cfg!(target_os = "macos") { 17. } else { 20. };

/// Hold the displayed snapshot while selecting so output arriving from the
/// PTY cannot change the text between pointer-up and Copy.
pub struct TerminalSelection {
    pub frame: Frame,
    buffer: Buffer,
    bounds: Rect,
    metrics: Metrics,
    kind: Kind,
    anchor: Anchor,
    end: Anchor,
    selected: Option<SelectionRange>,
}

impl TerminalSelection {
    pub(crate) fn set_grid_bounds(&mut self, bounds: Rect) {
        self.bounds = bounds;
    }

    #[cfg(test)]
    pub fn mouse_cell(
        bounds: Rect,
        (x, y): (f64, f64),
        rows: usize,
        cols: usize,
    ) -> (usize, usize) {
        Metrics::default().mouse_cell(bounds, (x, y), rows, cols)
    }

    fn anchor(frame: &Frame, bounds: Rect, pointer: (f64, f64), metrics: Metrics) -> Anchor {
        // Use the frozen grid, even if a different PTY size has since been
        // measured. Compare to the clamped cell's midpoint so a drag past
        // the right edge always includes its last glyph.
        let (row, col) = metrics.mouse_cell(bounds, pointer, frame.lines.len(), frame.cols);
        Anchor {
            point: (frame.top.saturating_add(row), col),
            right: pointer.0 - bounds.x - 14. >= (col as f64 + 0.5) * metrics.cw,
        }
    }
    #[cfg(test)]
    pub fn new(buffer: Buffer, bounds: Rect, pointer: (f64, f64)) -> Self {
        Self::with_kind(buffer, bounds, pointer, Kind::Simple)
    }
    #[cfg(test)]
    pub fn with_kind(buffer: Buffer, bounds: Rect, pointer: (f64, f64), kind: Kind) -> Self {
        Self::with_metrics(buffer, bounds, pointer, kind, Metrics::default())
    }
    pub fn with_metrics(
        mut buffer: Buffer,
        bounds: Rect,
        pointer: (f64, f64),
        kind: Kind,
        metrics: Metrics,
    ) -> Self {
        let frame = buffer.frame(buffer.top());
        let anchor = Self::anchor(&frame, bounds, pointer, metrics);
        // Semantic and line selections have content on the initial press.
        let selected = buffer.select_range(kind, anchor, anchor);
        Self {
            frame,
            buffer,
            bounds,
            metrics,
            kind,
            anchor,
            end: anchor,
            selected,
        }
    }
    #[cfg(test)]
    pub fn all(buffer: Buffer, bounds: Rect) -> Self {
        let mut selection = Self::new(buffer, bounds, (bounds.x, bounds.y));
        selection.select_all();
        selection
    }
    pub fn select_all(&mut self) {
        let range = self.buffer.select_all_range();
        self.kind = range.kind;
        self.anchor = Anchor {
            point: range.start,
            right: false,
        };
        self.end = Anchor {
            point: (range.end.0, range.end.1.saturating_sub(1)),
            right: range.end.1 != 0,
        };
        self.selected = Some(range);
    }
    pub fn extend(&mut self, pointer: (f64, f64)) {
        let end = Self::anchor(&self.frame, self.bounds, pointer, self.metrics);
        if end != self.end {
            self.end = end;
            self.selected = self.buffer.select_range(self.kind, self.anchor, end);
        }
    }
    pub fn scroll(&mut self, delta: isize, pointer: (f64, f64)) -> bool {
        let target = self.frame.top.saturating_add_signed(delta.saturating_neg());
        let before = self.frame.top;
        self.frame = self.buffer.frame(target);
        self.extend(pointer);
        before != self.frame.top
    }
    pub fn edge(&self, y: f64) -> isize {
        if y < self.bounds.y {
            ((self.bounds.y - y) / self.metrics.rh).ceil().min(6.) as isize
        } else if y > self.bounds.y + self.bounds.height {
            -((y - self.bounds.y - self.bounds.height) / self.metrics.rh)
                .ceil()
                .min(6.) as isize
        } else {
            0
        }
    }
    pub fn empty(&self) -> bool {
        self.selected.is_none()
    }
    fn range(&self, row: usize) -> Option<(usize, usize)> {
        if row >= self.frame.lines.len() {
            return None;
        }
        self.buffer
            .selection_columns(self.selected?, self.frame.top.checked_add(row)?)
    }
    pub fn text(&mut self) -> String {
        self.selected
            .map(|r| self.buffer.selection_text(r))
            .unwrap_or_default()
    }
    pub fn html(&self) -> Result<String, String> {
        self.buffer.selection_html_with_metrics(
            self.selected.ok_or("Select terminal text to copy")?,
            self.metrics.html(),
        )
    }
    pub fn link_at(&mut self, view: LinkView, point: Point) -> Option<Link> {
        self.buffer.link_at(view, point)
    }
    pub fn directory_at(&self, row: usize) -> Option<crate::terminal::Directory> {
        self.buffer.directory_at(row)
    }
}

#[derive(Clone, Hash, PartialEq, Eq)]
struct Row {
    // Part of the keyed row so a zoom also repaints unchanged PTY output.
    metrics: [u64; 3],
    typeface: Font,
    custom_glyphs: bool,
    index: usize,
    spans: Vec<Span>,
    selection: Option<(usize, usize)>,
    hits: Vec<(usize, usize, bool)>,
    mark: Option<&'static str>,
    flash: bool,
}

#[derive(Clone, Copy)]
pub struct Tools {
    pub(super) product_icons: ProductIcons,
    pub menu: Cage<Option<TerminalMenu>>,
    pub find: terminal_find_ui::FindUi,
    pub jobs: jobs_ui::JobUi,
    pub lsp: Cage<String>,
    pub count: Cage<String>,
    pub problems: ProblemUi,
    pub suggestions: Cage<Vec<Item>>,
    pub popup_bounds: Cage<Rect>,
    pub panel_kind: Cage<String>,
    pub can_inspect: Cage<bool>,
    pub panes: [TerminalPane; 4],
    pub panel_open: Cage<bool>,
    pub focus_side: Cage<usize>,
    pub split_focus: Cage<Option<usize>>,
    pub title: Cage<String>,
    pub sessions: Cage<Vec<Item>>,
    pub editor_sessions: Cage<Vec<Item>>,
    pub editor_id: Cage<Option<u64>>,
    pub side_editor_sessions: Cage<Vec<Item>>,
    pub side_editor_id: Cage<Option<u64>>,
    pub(crate) tab_styles: Cage<Vec<(u64, TabStyle)>>,
    pub(crate) bells: Cage<Vec<u64>>,
    pub(crate) title_tab: Cage<Option<(u64, TabStyle)>>,
    compact_tabs: Cage<bool>,
    editor_size: Cage<(f64, f64)>,
    standalone: bool,
}

#[derive(Clone, Copy)]
pub struct TerminalPane {
    pub grid: Node,
    pub ime: Node,
    pub title: Cage<String>,
    pub(crate) title_tab: Cage<Option<(u64, TabStyle)>>,
    metrics: Cage<Metrics>,
    typeface: Cage<Font>,
    custom_glyphs: Cage<bool>,
    theme: Cage<(Palette, bool)>,
    rows: Cage<Vec<Row>>,
    ime_cell: Cage<(usize, usize)>,
    cursor: Cage<Option<cursor_ui::Caret>>,
    cursor_phase: Cage<bool>,
    decorations: decorations_ui::Decorations,
    guidance: guidance_ui::Guidance,
    link_view: Cage<LinkView>,
    link_grid: Cage<LinkGrid>,
    link: Cage<Option<(Hit, String)>>,
    underlines: Cage<Vec<Underline>>,
    hint: Cage<Option<LinkHint>>,
    sticky_data: Cage<Option<(u64, StickyScroll)>>,
    sticky_hover: Cage<Option<u64>>,
    sticky_colors: Cage<crate::terminal::colors::Settings>,
    slider: Cage<Option<crate::terminal_scrollbar::Visual>>,
    horizontal: Cage<HorizontalView>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct LinkGrid {
    rows: usize,
    cols: usize,
    // The tooltip needs whole visible cells. Underlines can be clipped.
    first: usize,
    end: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
struct Underline {
    row: usize,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct LinkHint {
    row: usize,
    col: usize,
    min_col: usize,
    max_col: usize,
    cells: usize,
    text: String,
}

impl LinkHint {
    fn place(lines: &[Underline], grid: LinkGrid, label: &str, metrics: Metrics) -> Option<Self> {
        let first = lines.first()?;
        let last = lines.last()?;
        let (lo, hi) = (grid.first, grid.end);
        // Keep every occupied cell readable, including both ends of a wrap.
        // If a long URL fills the pane, use a free margin or just underline it.
        let (row, left, right) = if first.row > 0 {
            (first.row - 1, lo, hi)
        } else if last.row + 1 < grid.rows {
            (last.row + 1, lo, hi)
        } else if first.start.saturating_sub(lo) > hi.saturating_sub(last.end) {
            (first.row, lo, first.start.min(hi))
        } else {
            (last.row, last.end.max(lo), hi)
        };
        // The tooltip is an ordinary monospace label. Measure its capacity
        // without terminal tracking, then reserve whole grid cells so its
        // edge can never overlap a continuation of the link.
        let columns = right.saturating_sub(left);
        let advance = Metrics::new(metrics.font).cw;
        let available = ((columns as f64 * metrics.cw / advance).floor() as usize).min(74);
        let shortcut = label.split_whitespace().next()?;
        if available < shortcut.width() {
            return None;
        }
        let (text, units) = if label.width() + 2 <= available {
            (label.to_owned(), label.width() + 2)
        } else if available < shortcut.width() + 10 {
            (shortcut.to_owned(), (shortcut.width() + 2).min(available))
        } else {
            let mut short = String::new();
            let mut width = 3; // padding and ellipsis
            for g in label.graphemes(true) {
                width += g.width();
                if width > available {
                    break;
                }
                short.push_str(g);
            }
            short.push('…');
            (short, available)
        };
        let cells = ((units as f64 * advance / metrics.cw).ceil() as usize).min(columns);
        Some(Self {
            row,
            col: left,
            min_col: left,
            max_col: right - cells,
            cells,
            text,
        })
    }
    fn anchor(&self, col: usize) -> usize {
        col.saturating_sub(1).clamp(self.min_col, self.max_col)
    }
}

fn color(s: &str) -> Option<Color> {
    let n = u32::from_str_radix(s.strip_prefix('#')?, 16).ok()?;
    Some(Color((n >> 16) as u8, (n >> 8) as u8, n as u8, 255))
}

pub(super) fn overlay_color([r, g, b, a]: [u8; 4]) -> Color {
    Color(r, g, b, a)
}

fn rgb([r, g, b]: [u8; 3]) -> Color {
    Color(r, g, b, 255)
}

fn at(x: f64, y: f64) -> Style {
    Style::new()
        .position(Position::Absolute)
        .top(Length::Px(y))
        .left(Length::Px(x))
}

// Alacritty appends zero-width scalars to the preceding cell. Some (e.g.
// U+200B) start a separate Unicode grapheme. Keep them with that cell for
// selection, cursor redraw and Powerline's standalone-character check.
fn cell_graphemes(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut parts = text.grapheme_indices(true).peekable();
    std::iter::from_fn(move || {
        let (i, first) = parts.next()?;
        let mut end = i + first.len();
        while let Some(&(_, next)) = parts.peek() {
            if next.is_ascii() || next.width() != 0 {
                break;
            }
            end += next.len();
            parts.next();
        }
        Some((i, &text[i..end]))
    })
}

// Runs can start after a blank gap, and one displayed glyph can occupy two
// columns or contain several code points. Never cut inside such a glyph.
fn selection_runs(text: &str, col: usize, (start, end): (usize, usize)) -> [(usize, &str); 3] {
    let mut left = (0, col);
    let mut right = (0, col);
    let mut x = col;
    for (i, glyph) in cell_graphemes(text) {
        if x >= end {
            break;
        }
        x += glyph.width();
        right = (i + glyph.len(), x);
        if x <= start {
            left = right;
        }
    }
    [
        (col, &text[..left.0]),
        (left.1, &text[left.0..right.0]),
        (right.1, &text[right.0..]),
    ]
}

// Text shaping cannot express an arbitrary terminal advance. When a workspace
// changes that advance, anchor each non-blank grapheme at its grid column.
// The span still owns its entire ANSI background, including skipped spaces.
fn spaced_glyphs(text: &str, mut col: usize) -> impl Iterator<Item = (usize, usize, &str)> {
    cell_graphemes(text).filter_map(move |(_, glyph)| {
        let start = col;
        col += glyph.width();
        (start < col && glyph != " ").then_some((start, col, glyph))
    })
}

// An explicit family may be proportional, and fallback glyphs can have
// different advances even when the measured cell matches our default.
fn position_clusters(typeface: &Font, font: f64, cw: f64) -> bool {
    !typeface.families.is_empty() || cw != Metrics::new(font).cw
}

fn run_class(spaced: bool, bold: bool, italic: bool) -> &'static str {
    match (spaced, bold, italic) {
        (true, true, true) => "term-run strong term-italic term-spaced",
        (true, false, true) => "term-run term-italic term-spaced",
        (true, true, false) => "term-run strong term-spaced",
        (true, false, false) => "term-run term-spaced",
        (false, true, true) => "term-run strong term-italic",
        (false, false, true) => "term-run term-italic",
        (false, true, false) => "term-run strong",
        (false, false, false) => "term-run",
    }
}

fn terminal_row(row: Row, theme: Cage<(Palette, bool)>) -> impl Widget {
    let [font, cw, rh] = row.metrics.map(f64::from_bits);
    let top = 6. + row.index as f64 * rh;
    let cells = move |start: usize, end: usize| {
        at(14. + cw * start as f64, 0.)
            .width(Length::Px(cw * (end - start) as f64))
            .height(Length::Px(rh))
    };
    let mut widget = view()
        .class("term-row")
        .style(at(0., top).height(Length::Px(rh)));
    // Match RSCode's order: cell backgrounds, search, selection, glyphs.
    // Keep the common row (no overlays) on its single-node-per-run path.
    let spaced = position_clusters(&row.typeface, font, cw);
    let styled = |span: &Span| {
        span.rendition() != Default::default()
            || (row.custom_glyphs && powerline_ui::contains(&span.text))
    };
    let layered =
        spaced || row.selection.is_some() || !row.hits.is_empty() || row.spans.iter().any(styled);
    let mut styled_runs = Vec::new();
    let mut text_runs = Vec::new();
    let mut selected_runs = Vec::new();
    let base = at(0., 0.)
        .height(Length::Px(rh))
        .font_size(font)
        .line_height(rh);
    let regular = row.typeface.apply(base.clone(), false);
    let bold = row.typeface.apply(base, true);
    let selected_style = |style: Style| {
        theme.map(move |(palette, _)| {
            let style = style.clone();
            match palette.selection_foreground {
                Some(fg) => style.color(rgb(fg)),
                None => style,
            }
        })
    };
    for span in row.spans {
        let class = run_class(spaced, span.bold, false);
        let ink = color(&span.color).map(|c| {
            if span.ink.is_some_and(|ink| ink.is_dim()) {
                Color(c.0, c.1, c.2, 128)
            } else {
                c
            }
        });
        let run = move || text().selectable(false).class(class);
        let base = if span.bold { &bold } else { &regular };
        let style = |x: f64| {
            let s = base.clone().left(Length::Px(x));
            if let Some(fg) = ink { s.color(fg) } else { s }
        };
        let bg = color(&span.background);
        if layered && let Some(bg) = bg {
            let area = cells(span.col, span.col + span.text.width());
            widget = widget.fill(view().style(area.background(bg)));
        }
        if layered && styled(&span) {
            let Color(r, g, b, a) = ink.unwrap_or(Color(0xd4, 0xdc, 0xea, 255));
            let run = rendition_ui::StyledRun {
                cells: span.text.width(),
                rendition: span.rendition(),
                typeface: row.typeface.clone(),
                custom_glyphs: row.custom_glyphs,
                text: span.text,
                bold: span.bold,
                metrics: row.metrics,
                ink: [r, g, b, a],
            };
            styled_runs.push(rendition_ui::row_run(run, span.col, row.selection, theme));
        } else if spaced {
            for (start, end, glyph) in spaced_glyphs(&span.text, span.col) {
                let x = 14. + cw * start as f64;
                let glyph_style = style(x).width(Length::Px(cw * (end - start) as f64));
                let node = run().content(glyph.to_owned());
                let selected = row.selection.is_some_and(|(a, b)| a < end && start < b);
                let node = if selected {
                    node.style(selected_style(glyph_style))
                } else {
                    node.style(glyph_style)
                };
                text_runs.push(node);
            }
        } else if let Some(range) = row.selection {
            // Keep shaping at the original origin. Starting a new text run
            // at the selection edge repositions every glyph after the edge
            // when font advance differs from the terminal's cell width.
            let parts = selection_runs(&span.text, span.col, range);
            let start = span.col;
            for (part, (col, s)) in parts.iter().copied().enumerate() {
                if s.is_empty() {
                    continue;
                }
                let width = match parts.get(part + 1) {
                    Some(&(next, _))
                        if next > col && parts[part + 1..].iter().any(|(_, s)| !s.is_empty()) =>
                    {
                        Length::Px((next - col) as f64 * cw)
                    }
                    _ => Length::Percent(100.),
                };
                let window = at(14. + cw * col as f64, 0.)
                    .width(width)
                    .height(Length::Px(rh));
                let offset = -((col - start) as f64 * cw);
                let node = run().content(span.text.clone());
                let node = if part == 1 {
                    node.style(selected_style(style(offset)))
                } else {
                    node.style(style(offset))
                };
                selected_runs.push(view().class("term-selection-clip").style(window).fill(node));
            }
        } else {
            let mut s = style(14. + cw * span.col as f64);
            if let Some(bg) = bg {
                s = s.width(Length::Px(cw * span.text.width() as f64));
                if !layered {
                    s = s.background(bg)
                }
            }
            let text = run().style(s).content(span.text);
            if layered {
                text_runs.push(text)
            } else {
                widget = widget.fill(text)
            }
        }
    }
    if row.flash {
        widget = widget.fill(
            view()
                .class("term-flash")
                .style(at(0., 0.).height(Length::Px(rh))),
        );
    }
    if let Some(class) = row.mark {
        if class == "term-mark failed" {
            widget = widget.fill(
                text()
                    .selectable(false)
                    .class(class)
                    .style(theme.map(move |(p, _)| {
                        at(4., 0.)
                            .width(Length::Px(10.))
                            .height(Length::Px(rh))
                            .font_size(rh.min(16.))
                            .line_height(rh)
                            .color(overlay_color(p.overlays.failed))
                    }))
                    .content("×"),
            );
        } else {
            let d = (rh * 0.4).round().clamp(4., 7.);
            widget = widget.fill(view().class(class).style(theme.map(move |(p, _)| {
                let color = overlay_color(match class {
                    "term-mark passed" => p.overlays.passed,
                    "term-mark running" => p.overlays.running,
                    _ => p.overlays.pending,
                });
                let mark = at((8.5 - d / 2.).round(), ((rh - d) / 2.).round())
                    .width(Length::Px(d))
                    .height(Length::Px(d))
                    .border_color(color);
                if class == "term-mark passed" {
                    mark.background(color)
                } else {
                    mark
                }
            })));
        }
    }
    for (start, end, active) in row.hits {
        widget = widget.fill(
            view()
                .class(if active {
                    "term-hit current"
                } else {
                    "term-hit"
                })
                .style(theme.map(move |(p, _)| {
                    let o = &p.overlays;
                    let (bg, border) = if active {
                        (o.match_bg, o.match_border)
                    } else {
                        (o.other_bg, o.other_border)
                    };
                    cells(start, end)
                        .background(overlay_color(bg))
                        .border_color(overlay_color(border))
                })),
        );
    }
    if let Some((start, end)) = row.selection {
        widget = widget.fill(view().class("term-selection").style(theme.map(
            move |(p, active)| {
                let [r, g, b, a] = if *active {
                    p.selection
                } else {
                    p.inactive_selection
                };
                cells(start, end).background(Color(r, g, b, a))
            },
        )));
        if !selected_runs.is_empty() {
            widget = widget.fill(selected_runs);
        }
    }
    if !styled_runs.is_empty() {
        widget = widget.fill(styled_runs);
    }
    if !text_runs.is_empty() {
        widget = widget.fill(text_runs);
    }
    widget
}

pub(super) fn status_button(bus: &Bus, cmd: &'static str, label: Cage<String>) -> impl Widget {
    let bus = bus.clone();
    sapid::button()
        .unstyled()
        .class(if cmd == "restartLsp" {
            "status-link lsp-status"
        } else {
            "status-link"
        })
        .label(label)
        .on_press(move || bus.send(Action::Cmd(cmd.into())))
}

fn tab_region(
    id: u64,
    class: &'static str,
    name: String,
    content: impl Widget,
    bells: Cage<Vec<u64>>,
    send: impl Fn(Action) + 'static,
) -> impl Widget {
    use glory::render::{ContextEditPolicy, Role, SemanticId, Semantics};
    use std::sync::atomic::{AtomicU64, Ordering};
    static REGION: AtomicU64 = AtomicU64::new(1);
    let region = SemanticId::new(format!(
        "terminal-tab-{}",
        REGION.fetch_add(1, Ordering::Relaxed)
    ))
    .unwrap();
    view()
        .class(class)
        .role(Role::Group)
        .name(name)
        .semantics(Some(Box::new(Semantics {
            id: Some(region),
            context_menu: Some(ContextEditPolicy::Native),
            ..Default::default()
        })))
        .on(context_menu, move |event| {
            if let Event::ContextMenu { point, .. } = event {
                send(Action::TerminalTabMenu(
                    id,
                    point.x.round() as i32,
                    point.y.round() as i32,
                ));
            }
        })
        // Sapid buttons allow only inline children. Keep the non-interactive
        // bell on the keyed region, alongside the original hit target.
        .fill((content, bell_indicator(id, bells)))
}

fn tab_icon(style: TabStyle, icons: ProductIcons) -> impl Widget {
    let id = style.icon.unwrap_or_else(|| "terminal".to_owned());
    let icon = crate::terminal_style::fallback_icon(&id);
    terminal_symbol(icons, id, style.color, icon, false)
}

pub(super) fn terminal_symbol(
    icons: ProductIcons,
    id: String,
    color: Option<&'static str>,
    icon: &'static str,
    quick: bool,
) -> impl Widget {
    let class = match icon {
        "rust" | "python" | "git" | "js" | "ts" | "html" | "json" | "css" | "markdown" => {
            if quick {
                "tq-icon tq-code"
            } else {
                "term-icon term-icon-code"
            }
        }
        "debug" | "split" => {
            if quick {
                "tq-icon tq-symbol"
            } else {
                "term-icon term-icon-symbol"
            }
        }
        _ if quick => "tq-icon glyph",
        _ => "term-icon glyph",
    };
    product::picture(
        icons,
        id,
        16.,
        move |theme| match color {
            Some(name) => {
                let Color(r, g, b, a) = terminal_tint(name);
                [r, g, b, a]
            }
            None => theme.foreground,
        },
        move || {
            let tint = match color {
                Some("Black") => Style::new()
                    .color(terminal_tint("Black"))
                    .background(terminal_tint("White")),
                Some(name) => Style::new().color(terminal_tint(name)),
                None => Style::new(),
            };
            text()
                .selectable(false)
                .class(class)
                .style(tint)
                .content(glyph(icon))
        },
    )
}

// Editor and panel sessions are filtered independently. Always bind style and
// context actions to the original session, never to its visible list index.
fn styled_tabs(
    items: &[Item],
    styles: &[(u64, TabStyle)],
    prefix: &str,
) -> Vec<(Item, u64, TabStyle)> {
    items
        .iter()
        .filter_map(|item| {
            let Action::Cmd(cmd) = &item.action else {
                return None;
            };
            let id = cmd.strip_prefix(prefix)?.parse::<u64>().ok()?;
            let style = styles
                .iter()
                .find(|(key, _)| *key == id)
                .map(|(_, style)| style.clone())
                .unwrap_or_default();
            Some((item.clone(), id, style))
        })
        .collect()
}

// A shape rather than a font glyph so the signal stays visible with any
// shell font and doesn't replace the terminal's own icon or unread marker.
fn bell_indicator(id: u64, bells: Cage<Vec<u64>>) -> impl Widget {
    let piece = |x, y, w, h| {
        view()
            .class("term-bell-piece")
            .style(at(x, y).width(Length::Px(w)).height(Length::Px(h)))
    };
    view()
        .class(bells.map(move |ids| {
            if ids.contains(&id) {
                "term-bell"
            } else {
                "hidden"
            }
            .to_owned()
        }))
        .name("Terminal bell")
        .fill((
            piece(6., 0., 2., 3.),
            piece(2., 2., 10., 9.).class("term-bell-dome"),
            piece(1., 9., 12., 2.),
            piece(5., 12., 4., 2.),
        ))
}

fn tab_title(id: u64, bells: Cage<Vec<u64>>, title: String, editor: bool) -> impl Widget {
    text()
        .class(if editor { "te-title" } else { "term-title" })
        .style(bells.map(move |ids| {
            if ids.contains(&id) {
                Style::new().left(Length::Px(if editor { 43. } else { 47. }))
            } else {
                Style::new()
            }
        }))
        .content(title)
}

fn editor_tab(
    icons: ProductIcons,
    tab: Item,
    id: u64,
    style: TabStyle,
    active_tab: Node,
    bells: Cage<Vec<u64>>,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let select = send.clone();
    let close = send.clone();
    let name = if tab.detail.is_empty() {
        format!("Terminal: {}", tab.label)
    } else {
        format!("Terminal: {} · {}", tab.label, tab.detail)
    };
    let class = match tab.icon.as_str() {
        "warning" => "tab-label te-label exited",
        "info" => "tab-label te-label unread",
        _ => "tab-label te-label",
    };
    let close_name = format!("Close Terminal: {}", tab.label);
    let label = sapid::button()
        .unstyled()
        .class(class)
        .name(name.clone())
        .fill((
            tab_icon(style, icons),
            tab_title(id, bells, tab.label, true),
            text().class("te-detail").content(tab.detail),
        ))
        .on_press(move || select(tab.action.clone()));
    let close = sapid::button()
        .unstyled()
        .class("close i-close")
        .name(close_name)
        .label("×")
        .on_press(move || close(Action::Cmd(format!("termEditorClose:{id}"))));
    let mut content = view().class("te-tab-content");
    if tab.active {
        content = content.node_ref(active_tab);
    }
    tab_region(
        id,
        if tab.active {
            "tab terminal-editor-tab active"
        } else {
            "tab terminal-editor-tab"
        },
        format!("Editor tab {name}"),
        content.fill((label, close)),
        bells,
        send,
    )
}

fn tab_heading(
    icons: ProductIcons,
    current: Cage<Option<(u64, TabStyle)>>,
    title: Cage<String>,
    pane: bool,
    bells: Cage<Vec<u64>>,
    bus: &Bus,
) -> impl Widget {
    let bus = bus.clone();
    let heading = each(current.map(|item| item.iter().cloned().collect::<Vec<_>>()))
        .key(Clone::clone)
        .seed(move |(id, style)| {
            let select = bus.clone();
            let menu = bus.clone();
            let button = sapid::button()
                .unstyled()
                .class("term-heading")
                .name(title)
                .fill((
                    tab_icon(style, icons),
                    text()
                        .class(bells.map(move |ids| {
                            if ids.contains(&id) {
                                "term-heading-label ringing"
                            } else {
                                "term-heading-label"
                            }
                            .to_owned()
                        }))
                        .content(title),
                ))
                .on_press(move || select.send(Action::Cmd(format!("termSelect:{id}"))));
            tab_region(
                id,
                "term-title-hit",
                if pane {
                    "Terminal pane title"
                } else {
                    "Terminal title"
                }
                .into(),
                button,
                bells,
                move |a| menu.send(a),
            )
        });
    view()
        .class(if pane {
            "term-caption"
        } else {
            "terminal-name"
        })
        .fill(heading)
}

impl Tools {
    pub fn new(s: &Scope) -> Self {
        Self {
            product_icons: s.cage(Default::default()),
            jobs: jobs_ui::JobUi::new(s),
            menu: s.cage(None),
            find: terminal_find_ui::FindUi::new(s),
            lsp: s.cage("LSP · Off".to_string()),
            count: s.cage("0 errors   0 warnings".into()),
            problems: ProblemUi::new(s),
            suggestions: s.cage(vec![]),
            popup_bounds: s.cage(Rect::default()),
            panel_kind: s.cage(String::new()),
            editor_sessions: s.cage(Vec::new()),
            editor_id: s.cage(None),
            side_editor_sessions: s.cage(Vec::new()),
            side_editor_id: s.cage(None),
            can_inspect: s.cage(false),
            panes: std::array::from_fn(|_| TerminalPane::new(s)),
            panel_open: s.cage(true),
            focus_side: s.cage(0),
            split_focus: s.cage(None),
            title: s.cage(String::new()),
            sessions: s.cage(vec![]),
            tab_styles: s.cage(vec![]),
            bells: s.cage(vec![]),
            title_tab: s.cage(None),
            compact_tabs: s.cage(false),
            editor_size: s.cage((0., 0.)),
            standalone: false,
        }
    }
    pub fn place(self, code: Rect, x: f64, y: f64, count: usize) {
        let width = 430_f64.min(code.width - 8.).max(100.);
        let height = 28. * count as f64 + 10.;
        let px = x.min(code.width - width - 4.).max(2.);
        let py = if y + 26. + height > code.height {
            (y - height - 2.).max(0.)
        } else {
            y + 26.
        };
        set(
            self.popup_bounds,
            Rect {
                x: px,
                y: py,
                width,
                height,
            },
        );
    }
    pub fn popup(self, bus: &Bus) -> impl Widget {
        view()
            .class(self.suggestions.map(|s| {
                if s.is_empty() {
                    "hidden".to_string()
                } else {
                    "suggest".to_string()
                }
            }))
            .style(self.popup_bounds.map(|r| {
                at(r.x, r.y)
                    .width(Length::Px(r.width))
                    .height(Length::Px(r.height))
            }))
            .fill(items(self.suggestions, bus))
    }
    pub(super) fn editor_tabs(self, bus: &Bus, active_tab: Node, side: bool) -> impl Widget {
        let bus = bus.clone();
        let sessions = if side {
            self.side_editor_sessions
        } else {
            self.editor_sessions
        };
        each(sessions.map(move |items| {
            self.tab_styles
                .with(|styles| styled_tabs(items, styles, "termEditorSelect:"))
        }))
        .key(Clone::clone)
        .seed(move |(item, id, style)| {
            let bus = bus.clone();
            editor_tab(
                self.product_icons,
                item,
                id,
                style,
                active_tab,
                self.bells,
                move |action| bus.send(action),
            )
        })
    }

    pub(super) fn in_window(self) -> Self {
        Self {
            standalone: true,
            ..self
        }
    }

    // Unlike the main workbench, the auxiliary window has no document
    // editor to keep open on the left when the last primary tab leaves.
    fn only_side(self) -> bool {
        self.standalone && self.editor_id.get().is_none() && self.side_editor_id.get().is_some()
    }

    fn editor_visible(self, side: usize) -> bool {
        match side {
            2 => self.editor_id.get().is_some(),
            3 => self.side_editor_id.get().is_some(),
            _ => false,
        }
    }

    // A hidden panel may retain its search state. Never move that field to
    // an unrelated editor or cover another tool's tabs during a switch.
    fn find_target(self) -> Option<usize> {
        let side = self.focus_side.get();
        let visible = if side < 2 {
            !self.standalone
                && self.panel_open.get()
                && self.panel_kind.with(|kind| kind == "terminal")
                && (side == 0 || self.split_focus.get().is_some())
        } else {
            self.editor_visible(side)
        };
        visible.then_some(side)
    }

    pub(super) fn editor_groups(
        self,
        bus: &Bus,
        primary: impl Widget,
        active_side_tab: Node,
    ) -> impl Widget {
        let tool = toolbar(self.product_icons);
        // A text split belongs entirely to the left group. The three other
        // terminal grids keep their own nodes when the side group opens.
        view()
            .class(self.editor_size.map(|size| {
                if size.0 < 290. {
                    "editor-groups tight-groups"
                } else if size.0 < 410. {
                    "editor-groups compact-groups"
                } else {
                    "editor-groups"
                }
                .to_owned()
            }))
            .fill((
                view()
                    .class(self.focus_side.map(move |side| {
                        if self.only_side() {
                            "hidden"
                        } else if *side == 2 {
                            "editor-group primary-editor-group"
                        } else {
                            "editor-group primary-editor-group inactive-terminal-group"
                        }
                        .to_owned()
                    }))
                    .on(resize, move |event| {
                        if !self.only_side()
                            && let Event::Resize { size, .. } = event
                        {
                            set(self.editor_size, (size.width, size.height));
                        }
                    })
                    .fill((primary, self.editor_grid(bus, 2))),
                view()
                    .class(self.side_editor_id.map(move |_| {
                        if !self.editor_visible(3) {
                            "hidden"
                        } else if self.only_side() {
                            "editor-group sole-terminal-group"
                        } else if self.focus_side.get() == 3 {
                            "editor-group side-editor-group"
                        } else {
                            "editor-group side-editor-group inactive-terminal-group"
                        }
                        .to_owned()
                    }))
                    .on(resize, move |event| {
                        if self.only_side()
                            && let Event::Resize { size, .. } = event
                        {
                            set(self.editor_size, (size.width, size.height));
                        }
                    })
                    .fill((
                        view().class("strip").fill((
                            view()
                                .class("tabs")
                                .fill(self.editor_tabs(bus, active_side_tab, true)),
                            view().class("side-editor-tools").fill((
                                tool(bus, "new", "New Side Terminal", "termNewEditorSide"),
                                tool(
                                    bus,
                                    "search",
                                    "Find in Side Terminal (Ctrl+F)",
                                    "termSideAction:termFind",
                                ),
                                tool(
                                    bus,
                                    "refresh",
                                    "Restart Side Terminal",
                                    "termSideAction:restartTerm",
                                ),
                                tool(
                                    bus,
                                    "term-to-panel",
                                    "Move Side Terminal into Panel",
                                    "termSideAction:termToPanel",
                                ),
                                tool(
                                    bus,
                                    "term-to-window",
                                    "Move Side Terminal into New Window",
                                    "termSideAction:termToWindow",
                                ),
                                tool(bus, "term-side", "Open Terminal on Left", "termNewEditor"),
                            )),
                        )),
                        self.editor_grid(bus, 3),
                    )),
            ))
    }

    fn editor_grid(self, bus: &Bus, side: usize) -> impl Widget {
        view()
            .class(self.find.open.map(move |open| {
                if !self.editor_visible(side) {
                    "hidden"
                } else if *open && self.focus_side.get() == side {
                    "terminal term-editor-surface searching-terminal"
                } else {
                    "terminal term-editor-surface"
                }
                .to_owned()
            }))
            .fill(self.panes[side].widget(
                bus,
                side,
                self.split_focus,
                self.bells,
                self.product_icons,
            ))
    }

    pub(super) fn find_layer(self, bus: &Bus) -> impl Widget {
        // A single persistent field preserves IME composition, selection and
        // keyboard focus while moving between the two groups and the panel.
        view()
            .class(self.find.open.map(move |open| {
                match (*open, self.find_target()) {
                    (true, Some(0 | 1)) => "terminal term-find-layer",
                    (true, Some(_)) if self.editor_size.get().0 < 300. => {
                        "terminal term-find-layer editor-find-layer tight-find"
                    }
                    (true, Some(_)) => "terminal term-find-layer editor-find-layer",
                    _ => "hidden",
                }
                .to_owned()
            }))
            .style(
                self.editor_size
                    .map(move |&(width, height)| match self.find_target() {
                        Some(3) if !self.only_side() => at(width, 41.).width(Length::Px(width)),
                        Some(2 | 3) => at(0., 41.).width(Length::Px(width)),
                        _ => at(0., height),
                    }),
            )
            .fill(self.find.widget(
                bus,
                self.focus_side,
                self.panes.map(|p| p.theme),
                self.product_icons,
            ))
    }

    pub fn panel(self, bus: &Bus, debug: debug_ui::DebugUi) -> impl Widget {
        view()
            .class(self.panel_kind.map(move |kind| {
                if kind == "terminal" && !self.panel_open.get() {
                    "bottom-panel".to_owned()
                } else {
                    format!("bottom-panel {kind}")
                }
            }))
            .fill(self.panel_contents(bus, debug))
    }

    fn panel_contents(self, bus: &Bus, debug: debug_ui::DebugUi) -> impl Widget {
        let tool = toolbar(self.product_icons);
        let multiple = self.sessions.map(|tabs| {
            if tabs.len() > 1 {
                "term-nav".to_owned()
            } else {
                "hidden".to_owned()
            }
        });
        let cmd = |label: &'static str,
                   class: &'static str,
                   command: &'static str,
                   icon: &'static str| {
            let bus = bus.clone();
            sapid::button()
                .unstyled()
                .class(class)
                .name(label)
                .label(self.panel_kind.map(move |kind| {
                    if kind == "terminal" && !icon.is_empty() && self.compact_tabs.get() {
                        glyph(icon).to_owned()
                    } else {
                        label.to_owned()
                    }
                }))
                .on_press(move || bus.send(Action::Cmd(command.into())))
        };
        view()
            .class(self.panel_kind.map(move |kind| {
                if kind == "terminal" && !self.panel_open.get() {
                    "hidden".to_owned()
                } else {
                    "terminal-deck".to_owned()
                }
            }))
            .fill((
                view()
                    .on(resize, move |event| {
                        if let Event::Resize { size, .. } = event {
                            set(self.compact_tabs, size.width < 780.);
                        }
                    })
                    .class(self.find.open.map(move |open| {
                        if *open && matches!(self.find_target(), Some(0 | 1)) {
                            "panel-tabs finding"
                        } else if self.compact_tabs.get() {
                            "panel-tabs term-compact"
                        } else {
                            "panel-tabs"
                        }
                        .to_owned()
                    }))
                    .fill((
                        cmd(
                            "Problems",
                            "panel-label problems-label",
                            "showProblems",
                            "problems",
                        ),
                        text().class("pb-count").content(self.problems.count),
                        cmd("Terminal", "panel-label terminal-label", "showTerminal", ""),
                        cmd("Tasks", "panel-label tasks-label", "taskOutput", "task"),
                        cmd(
                            "Test Results",
                            "panel-label test-results-label",
                            "testing.results",
                            "testing",
                        )
                        .class(self.jobs.has_results.map(move |visible| {
                            if *visible || self.panel_kind.with(|k| k == "test-results") {
                                "panel-label test-results-label".to_owned()
                            } else {
                                "hidden".to_owned()
                            }
                        })),
                        cmd(
                            "Console",
                            "panel-label console-label",
                            "debugConsoleShow",
                            "terminal",
                        ),
                        cmd(
                            "Inspector",
                            "panel-label inspect-label",
                            "debugInspectShow",
                            "debug",
                        )
                        .class(self.can_inspect.map(|paused| {
                            if *paused {
                                "panel-label inspect-label"
                            } else {
                                "panel-label inspect-label inactive-inspector"
                            }
                            .to_owned()
                        })),
                        view().class("spacer"),
                        tab_heading(
                            self.product_icons,
                            self.title_tab,
                            self.title,
                            false,
                            self.bells,
                            bus,
                        ),
                        view().class("terminal-tools").fill((
                            view().class(multiple).fill((
                                tool(bus, "prev", "Previous Terminal", "termPanelAction:prevTerm"),
                                tool(bus, "next", "Next Terminal", "termPanelAction:nextTerm"),
                            )),
                            tool(bus, "new", "New Terminal", "newPanelTerm"),
                            tool(
                                bus,
                                "down",
                                "New Terminal With Profile…",
                                "termProfilePanel",
                            ),
                            tool(
                                bus,
                                "search",
                                "Find in Terminal (Ctrl+F)",
                                "termPanelAction:termFind",
                            ),
                            glory::ui::fragment((
                                tool(
                                    bus,
                                    "term-to-editor",
                                    "Move Terminal into Editor",
                                    "termPanelAction:termToEditor",
                                ),
                                tool(
                                    bus,
                                    "term-to-window",
                                    "Move Terminal into New Window",
                                    "termPanelAction:termToWindow",
                                ),
                            )),
                            tool(
                                bus,
                                "term-select-all",
                                "Select All in Terminal (Ctrl+Shift+L)",
                                "termPanelAction:termSelectAll",
                            ),
                            tool(
                                bus,
                                "term-history",
                                "Command History (Ctrl+Shift+R)",
                                "termPanelAction:termHistory",
                            ),
                            view()
                                .class(self.split_focus.map(|side| {
                                    if side.is_none() {
                                        "term-action"
                                    } else {
                                        "hidden"
                                    }
                                    .to_owned()
                                }))
                                .fill(tool(
                                    bus,
                                    "split",
                                    "Split Terminal (Ctrl+Shift+5)",
                                    "termPanelAction:splitTerm",
                                )),
                            view()
                                .class(self.split_focus.map(|side| {
                                    if side.is_some() {
                                        "term-action"
                                    } else {
                                        "hidden"
                                    }
                                    .to_owned()
                                }))
                                .fill(tool(
                                    bus,
                                    "join",
                                    "Unsplit Terminals",
                                    "termPanelAction:joinTerm",
                                )),
                            tool(bus, "clear", "Clear Terminal", "termPanelAction:clearTerm"),
                            tool(
                                bus,
                                "refresh",
                                "Restart Terminal",
                                "termPanelAction:restartTerm",
                            ),
                            tool(bus, "trash", "Kill Terminal", "termPanelAction:killTerm"),
                        )),
                        tool(bus, "close", "Hide Panel", "hidePanel"),
                    )),
                self.problems.widget(bus),
                view().class(self.find.open.map(move |open| {
                    if *open && matches!(self.find_target(), Some(0 | 1)) {
                        "term-find-space"
                    } else {
                        "hidden"
                    }
                    .to_owned()
                })),
                view()
                    .class(self.compact_tabs.map(move |compact| {
                        if *compact
                            || (self.find.open.get() && matches!(self.find_target(), Some(0 | 1)))
                        {
                            "term-body show-caption"
                        } else {
                            "term-body"
                        }
                        .to_owned()
                    }))
                    .fill((
                        self.panes[0].widget(
                            bus,
                            0,
                            self.split_focus,
                            self.bells,
                            self.product_icons,
                        ),
                        self.panes[1].widget(
                            bus,
                            1,
                            self.split_focus,
                            self.bells,
                            self.product_icons,
                        ),
                        self.session_list(bus),
                    )),
                self.jobs.output(bus, self.product_icons),
                self.jobs.results.widget(bus, self.product_icons),
                view().class("inspector-host").fill(debug.inspector(bus)),
                debug.console.widget(bus),
            ))
    }

    fn session_list(self, bus: &Bus) -> impl Widget {
        let bus = bus.clone();
        view()
            .class(self.sessions.map(|tabs| {
                if tabs.len() > 1 {
                    "term-sessions".to_owned()
                } else {
                    "hidden".to_owned()
                }
            }))
            .fill(
                each(self.sessions.map(move |items| {
                    self.tab_styles
                        .with(|styles| styled_tabs(items, styles, "termSelect:"))
                }))
                .key(Clone::clone)
                .seed(move |(tab, id, style)| {
                    let select = bus.clone();
                    let menu = bus.clone();
                    let state = match tab.icon.as_str() {
                        "warning" => "exited",
                        "info" => "unread",
                        _ => "live",
                    };
                    let class = format!(
                        "term-session {state}{}",
                        if tab.active { " selected" } else { "" }
                    );
                    let name = format!("{} · {}", tab.label, tab.detail);
                    let button = sapid::button()
                        .unstyled()
                        .class(class)
                        .name(name.clone())
                        .fill((
                            tab_icon(style, self.product_icons),
                            text().class("term-marker").content(match state {
                                "unread" => "●",
                                "exited" => "○",
                                _ if tab.active => "›",
                                _ => "",
                            }),
                            tab_title(id, self.bells, tab.label, false),
                            text().class("term-dir").content(tab.detail),
                        ))
                        .on_press(move || select.send(tab.action.clone()));
                    tab_region(
                        id,
                        "term-tab-region",
                        format!("Terminal tab {name}"),
                        button,
                        self.bells,
                        move |a| menu.send(a),
                    )
                }),
            )
    }
}

// Both search results and links can span rows outside the current view.
fn slices(hit: Hit, top: usize, rows: usize, cols: usize) -> impl Iterator<Item = Underline> {
    let from = hit.start.0.max(top);
    let to = hit.end.0.saturating_add(1).min(top.saturating_add(rows));
    (from..to).filter_map(move |row| {
        let start = if row == hit.start.0 { hit.start.1 } else { 0 };
        let end = if row == hit.end.0 {
            hit.end.1.min(cols)
        } else {
            cols
        };
        (start < end).then_some(Underline {
            row: row - top,
            start,
            end,
        })
    })
}

fn row_metrics(m: Metrics) -> [u64; 3] {
    [m.font, m.cw, m.rh].map(f64::to_bits)
}

impl TerminalPane {
    pub(crate) fn font(self) -> Font {
        self.typeface.get_untracked()
    }

    pub(crate) fn set_font(self, font: Font) {
        if self.typeface.with_untracked(|old| old == &font) {
            return;
        }
        set(self.typeface, font.clone());
        // A family or weight change can leave both the PTY revision and
        // cell size untouched, in particular during a frozen selection.
        self.rows.revise(|rows| {
            for row in rows {
                row.typeface = font.clone();
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn custom_glyphs_enabled(self) -> bool {
        self.custom_glyphs.get_untracked()
    }

    pub(crate) fn set_custom_glyphs(self, enabled: bool) {
        if self.custom_glyphs.get_untracked() == enabled {
            return;
        }
        set(self.custom_glyphs, enabled);
        // A frozen grid may never receive a new frame while settings change.
        self.rows.revise(|rows| {
            for row in rows {
                row.custom_glyphs = enabled;
            }
        });
    }

    pub(crate) fn set_terminal_theme(self, palette: Palette, active: bool) {
        set(self.theme, (palette, active));
    }

    #[cfg(test)]
    pub(crate) fn painted_theme(self) -> (Palette, bool) {
        self.theme.get_untracked()
    }

    #[cfg(test)]
    pub(crate) fn painted_spans(self) -> Vec<Vec<Span>> {
        self.rows
            .with_untracked(|rows| rows.iter().map(|row| row.spans.clone()).collect())
    }
    pub fn metrics(self) -> Metrics {
        self.metrics.get_untracked()
    }

    pub fn set_metrics(self, metrics: Metrics) {
        if self.metrics() == metrics {
            return;
        }
        self.show_link(None);
        set(self.metrics, metrics);
        // A zoom can leave the number of columns and the PTY revision
        // unchanged. Re-key the already painted rows even in that case.
        let key = row_metrics(metrics);
        self.rows.revise(|rows| {
            for row in rows {
                row.metrics = key;
            }
        });
    }

    pub fn link_view(self) -> LinkView {
        self.link_view.get_untracked()
    }

    /// Hit-test the painted cells, not the latest PTY output. Unlike a
    /// selection endpoint, a pointer in padding must never snap to a glyph.
    pub fn link_cell(self, bounds: Rect, (x, y): (f64, f64)) -> Option<(LinkView, Point)> {
        let view = self.link_view();
        let x = self.content_x(bounds, x)? - 14.;
        let y = y - bounds.y - 6.;
        let Metrics { cw, rh, .. } = self.metrics();
        let grid = self.visible_link_grid(bounds, view);
        if !(0.0..cw * grid.cols as f64).contains(&x) || !(0.0..rh * grid.rows as f64).contains(&y)
        {
            return None;
        }
        let point = (view.top.checked_add((y / rh) as usize)?, (x / cw) as usize);
        // The controller reuses a resolved link while the pointer stays on
        // it. Move only the hint, without rebuilding terminal or link rows.
        let resized = self.link_grid.get_untracked() != grid;
        if resized {
            set(self.link_grid, grid);
        }
        if self
            .link_hit()
            .is_some_and(|hit| (hit.start..hit.end).contains(&point))
        {
            if resized {
                self.show_link(self.link.get_untracked().map(|(h, s)| (h, point, s)));
            } else if let Some(col) = self.hint.with_untracked(|hint| {
                let hint = hint.as_ref()?;
                let next = hint.anchor(point.1);
                (next != hint.col).then_some(next)
            }) {
                self.hint.revise(|hint| {
                    if let Some(h) = hint {
                        h.col = col;
                    }
                });
            }
        }
        Some((view, point))
    }
    pub fn show_link(self, link: Option<(Hit, Point, String)>) {
        let view = self.link_view();
        let grid = self.link_grid.get_untracked();
        let (rows, cols) = (grid.rows, grid.cols);
        let Some((hit, point, label)) = link.filter(|(hit, p, _)| {
            (hit.start..hit.end).contains(p)
                && (view.top..view.top.saturating_add(rows)).contains(&p.0)
                && p.1 < cols
        }) else {
            set(self.link, None);
            set(self.underlines, vec![]);
            set(self.hint, None);
            return;
        };
        let lines: Vec<_> = slices(hit, view.top, rows, cols).collect();
        let mut hint = LinkHint::place(&lines, grid, &label, self.metrics());
        if let Some(tip) = hint.as_mut() {
            tip.col = tip.anchor(point.1);
        }
        set(self.link, Some((hit, label)));
        set(self.underlines, lines);
        set(self.hint, hint);
    }
    pub fn link_hit(self) -> Option<Hit> {
        self.link
            .with_untracked(|current| current.as_ref().map(|(hit, _)| *hit))
    }
    #[cfg(test)]
    pub fn link_hint(self) -> Option<String> {
        self.link.get_untracked().map(|(_, label)| label)
    }
    fn new(s: &Scope) -> Self {
        Self {
            grid: s.cage(None),
            ime: s.cage(None),
            title: s.cage(String::new()),
            title_tab: s.cage(None),
            rows: s.cage(vec![]),
            metrics: s.cage(Metrics::default()),
            typeface: s.cage(Font::default()),
            custom_glyphs: s.cage(true),
            theme: s.cage((Palette::default(), true)),
            ime_cell: s.cage((0, 0)),
            cursor: s.cage(None),
            cursor_phase: s.cage(true),
            decorations: decorations_ui::Decorations::new(s),
            guidance: guidance_ui::Guidance::new(s),
            link_view: s.cage(LinkView::default()),
            link_grid: s.cage(LinkGrid::default()),
            link: s.cage(None),
            underlines: s.cage(vec![]),
            hint: s.cage(None),
            sticky_data: s.cage(None),
            sticky_hover: s.cage(None),
            sticky_colors: s.cage(Default::default()),
            slider: s.cage(None),
            horizontal: s.cage(HorizontalView::default()),
        }
    }
    fn grid_widget(self, name: &'static str, measure: impl Fn() + 'static) -> impl Widget {
        crate::terminal::view::grid(
            self.grid,
            "term-grid",
            self.theme
                .map(|(p, _)| Style::new().background(rgb(p.background))),
            move |width, height| {
                self.decorations.resize(width, height);
                measure();
            },
            (
                self.grid_content(name),
                self.initial_hint_widget(),
                self.ruler_widget(),
                self.slider_widget(),
                self.horizontal_widget(),
                self.command_tooltip_widget(),
                self.size_overlay_widget(),
            ),
        )
    }

    fn grid_content(self, name: &'static str) -> impl Widget {
        view()
            .class("term-grid-content")
            .style(self.horizontal.map(width_ui::content_style))
            .fill((
                crate::terminal::view::rows(self.rows, move |row| terminal_row(row, self.theme)),
                self.guide_widget(),
                self.command_highlight_widget(),
                self.quick_fix_widget(),
                self.cursor_widget(),
                each(self.underlines).key(Clone::clone).seed(move |line| {
                    view()
                        .class("term-link-underline")
                        .style(self.metrics.map(move |m| {
                            let h = (m.rh * 0.1).round().clamp(1., 3.);
                            at(
                                14. + m.cw * line.start as f64,
                                6. + m.rh * (line.row + 1) as f64 - h - 1.,
                            )
                            .height(Length::Px(h))
                            .width(Length::Px(m.cw * (line.end - line.start) as f64))
                            .background(overlay_color(self.theme.get().0.overlays.hint_link))
                        }))
                }),
                view()
                    .class(self.hint.map(|hint| {
                        if hint.is_some() {
                            "term-link-hint".to_owned()
                        } else {
                            "hidden".to_owned()
                        }
                    }))
                    .name(self.link.map(|link| {
                        link.as_ref()
                            .map(|(_, label)| label.clone())
                            .unwrap_or_default()
                    }))
                    .style(self.hint.map(move |hint| {
                        let m = self.metrics.get();
                        match hint {
                            Some(h) => at(14. + m.cw * h.col as f64, 6. + m.rh * h.row as f64)
                                .height(Length::Px(m.rh))
                                .width(Length::Px(m.cw * h.cells as f64))
                                .background(overlay_color(self.theme.get().0.overlays.widget_bg))
                                .border_color(overlay_color(
                                    self.theme.get().0.overlays.widget_border,
                                )),
                            None => Style::new(),
                        }
                    }))
                    .fill(
                        text()
                            .class("term-link-label")
                            .selectable(false)
                            .style(self.metrics.map(move |m| {
                                Style::new()
                                    .color(overlay_color(self.theme.get().0.overlays.widget_fg))
                                    .font_size(m.font * 12. / 14.)
                                    .line_height((m.rh * 0.8).round())
                            }))
                            .content(self.hint.map(|hint| {
                                hint.as_ref().map(|h| h.text.clone()).unwrap_or_default()
                            })),
                    ),
                input()
                    .class("ime")
                    .name(name)
                    .style(self.ime_cell.map(move |&(row, col)| {
                        let m = self.metrics.get();
                        let style = at(14. + m.cw * col as f64, 6. + m.rh * row as f64)
                            .font_size(m.font)
                            .line_height(m.rh)
                            .height(Length::Px(m.rh));
                        self.typeface.with(|font| font.apply(style, false))
                    }))
                    .node_ref(self.ime),
                self.sticky_widget(),
            ))
    }
    fn widget(
        self,
        bus: &Bus,
        side: usize,
        split: Cage<Option<usize>>,
        bells: Cage<Vec<u64>>,
        icons: ProductIcons,
    ) -> impl Widget {
        let resize_bus = bus.clone();
        let name = match side {
            0 => "Terminal input",
            1 => "Right terminal input",
            2 => "Terminal editor input",
            _ => "Side terminal editor input",
        };
        view()
            .class(split.map(move |active| {
                match *active {
                    _ if side >= 2 => "term-pane",
                    None if side == 1 => "hidden",
                    None => "term-pane",
                    Some(n) if n == side => "term-pane paired selected",
                    Some(_) => "term-pane paired",
                }
                .to_owned()
            }))
            .style(self.theme.map(|(p, _)| {
                p.border
                    .map_or_else(Style::new, |c| Style::new().border_color(rgb(c)))
            }))
            .fill((
                tab_heading(icons, self.title_tab, self.title, true, bells, bus),
                self.grid_widget(name, move || resize_bus.send(Action::MeasureTerminal)),
            ))
    }
    pub fn frame(self, frame: Frame, focused: bool, selection: Option<&TerminalSelection>) {
        self.decorated_frame(frame, focused, selection, &[], None, None);
    }
    pub fn menu_point(self, bounds: Rect) -> (f64, f64) {
        let (row, col) = self.ime_cell.get_untracked();
        let m = self.metrics();
        let h = self.horizontal.get_untracked();
        let x = bounds.x + 14. + m.cw * col as f64;
        let y = bounds.y + 6. + m.rh * (row + 1) as f64;
        if h.width > 0. {
            let width = bounds.width.min(h.width - h.offset);
            (
                (x - h.offset).clamp(bounds.x, bounds.x + (width - 1.).max(0.)),
                y.min(bounds.y + (bounds.height - 1.).max(0.)),
            )
        } else {
            (x, y)
        }
    }
    pub fn decorated_frame(
        self,
        frame: Frame,
        focused: bool,
        selection: Option<&TerminalSelection>,
        hits: &[Hit],
        current: Option<usize>,
        flash: Option<usize>,
    ) {
        let view = LinkView::from(&frame);
        if self.link_view() != view {
            self.set_quick_fix(None);
            self.guidance.clear_hint();
            // Invalidate hit testing immediately. The next projection may
            // still have the same hovered command despite streaming output.
            set(self.sticky_data, None);
            if self.link_hit().is_some() {
                self.show_link(None);
            }
            set(self.link_view, view);
            set(
                self.link_grid,
                LinkGrid {
                    rows: view.rows,
                    cols: view.cols,
                    first: 0,
                    end: view.cols,
                },
            );
        }
        self.update_cursor(&frame, focused);
        let m = self.metrics();
        let metrics = row_metrics(m);
        let projection = frame.decorations(self.decorations.settings.get_untracked(), m.rh, flash);
        self.decorations.capture_finished(&frame, &projection);
        let mut marks = projection.gutter.iter().copied().peekable();
        // Skip offscreen results and slice multi-row hits at grid boundaries.
        let mut ranges = vec![vec![]; frame.lines.len()];
        let first = hits.partition_point(|hit| hit.end.0 < frame.top);
        let bottom = frame.top + frame.lines.len();
        for (n, hit) in hits
            .iter()
            .enumerate()
            .skip(first)
            .take_while(|(_, h)| h.start.0 < bottom)
        {
            for line in slices(*hit, view.top, view.rows, view.cols) {
                ranges[line.row].push((line.start, line.end, Some(n) == current));
            }
        }
        let custom_glyphs = self.custom_glyphs.get_untracked();
        let typeface = self.font();
        let rows = frame
            .lines
            .into_iter()
            .enumerate()
            .map(|(index, spans)| Row {
                metrics,
                typeface: typeface.clone(),
                custom_glyphs,
                index,
                flash: flash == Some(frame.top + index),
                hits: std::mem::take(&mut ranges[index]),
                mark: marks
                    .next_if(|(row, _)| *row == index)
                    .map(|(_, status)| decorations_ui::gutter_class(status)),
                selection: selection.and_then(|s| s.range(index)),
                spans,
            })
            .collect();
        self.decorations.apply(projection);
        set(self.rows, rows);
    }
}

#[cfg(test)]
#[path = "terminal_spacing_paint_tests.rs"]
mod spacing_paint_tests;

#[cfg(test)]
#[path = "terminal_link_ui_tests.rs"]
mod terminal_link_ui_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn named_tab_node(app: &glory::App, name: &str) -> NodeId {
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

    fn editor_item() -> Item {
        Item {
            label: "PowerShell".into(),
            detail: "devet".into(),
            icon: "terminal".into(),
            active: true,
            depth: 0,
            action: Action::Cmd("termEditorSelect:37".into()),
        }
    }

    #[test]
    fn editor_tab_actions_and_style_keep_their_session_id() {
        let app = glory::App::memory();
        let actions = app.scope().cage(Vec::new());
        let style = TabStyle {
            icon: Some("rust".into()),
            color: Some("Blue"),
            name: None,
        };
        let styles = [(8, TabStyle::default()), (37, style.clone())];
        let mut rows = styled_tabs(&[editor_item()], &styles, "termEditorSelect:");
        assert!(styled_tabs(&[editor_item()], &styles, "termSelect:").is_empty());
        let (item, id, actual) = rows.pop().unwrap();
        assert!(actual == style);
        app.mount(editor_tab(
            app.scope().cage(Default::default()),
            item,
            id,
            actual,
            app.scope().cage(None),
            app.scope().cage(Vec::new()),
            move |a| actions.revise(|items| items.push(a)),
        ))
        .unwrap();
        for name in ["Terminal: PowerShell · devet", "Close Terminal: PowerShell"] {
            app.dispatch(named_tab_node(&app, name), Event::Activate)
                .unwrap();
        }
        assert!(
            actions.get_untracked()
                == [
                    Action::Cmd("termEditorSelect:37".into()),
                    Action::Cmd("termEditorClose:37".into()),
                ]
        );
    }

    #[test]
    fn hidden_terminal_slots_do_not_claim_the_shared_find_field() {
        let app = glory::App::memory();
        let tools = Tools::new(app.scope());
        set(tools.find.open, true);
        set(tools.editor_id, Some(21));
        set(tools.side_editor_id, Some(33));
        set(tools.split_focus, Some(1));
        for kind in ["problems", "tasks", "console", "inspect", ""] {
            set(tools.panel_kind, kind.to_owned());
            for side in 0..4 {
                set(tools.focus_side, side);
                assert_eq!(tools.find_target(), (side >= 2).then_some(side));
            }
        }
        set(tools.side_editor_id, None);
        assert_eq!(tools.find_target(), None);
        set(tools.panel_kind, "terminal".to_owned());
        assert_eq!(tools.find_target(), None);
        set(tools.focus_side, 1);
        assert_eq!(tools.find_target(), Some(1));
        set(tools.split_focus, None);
        assert_eq!(tools.find_target(), None);
        set(tools.focus_side, 0);
        assert_eq!(tools.find_target(), Some(0));
        set(tools.panel_open, false);
        assert_eq!(tools.find_target(), None);
        set(tools.focus_side, 2);
        assert_eq!(tools.find_target(), Some(2));
        set(tools.editor_id, None);
        assert_eq!(tools.find_target(), None);
    }

    #[test]
    fn detached_terminal_window_expands_remaining_side_and_its_find_field() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};

        let win = WindowApp::new();
        win.renderer().set_viewport(420, 360, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css"),
            "\n",
            include_str!("../ui/terminal_find.css"),
        ));
        let app = win.app();
        let ui = Ui::new(app.scope());
        let mut side_tab = editor_item();
        side_tab.label = "Side".into();
        side_tab.action = Action::Cmd("termEditorSelect:58".into());
        set(ui.tools.editor_sessions, vec![editor_item()]);
        set(ui.tools.editor_id, Some(37));
        set(ui.tools.side_editor_sessions, vec![side_tab]);
        set(ui.tools.side_editor_id, Some(58));
        set(ui.tools.focus_side, 3);
        set(ui.tools.find.open, true);
        win.mount(terminal_window(ui, Bus::for_ui_tests())).unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |id| {
            let (tx, rx) = std::sync::mpsc::channel();
            app.scope()
                .request(Query::Bounds(id), move |result| {
                    if let Ok(QueryValue::Bounds(rect)) = result {
                        tx.send(rect).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        settle();
        let [a, b, left, right] = ui.tools.panes.map(|pane| pane.grid.get_untracked());
        assert!(a.is_none() && b.is_none());
        let left = left.unwrap();
        let right = right.unwrap();
        let find = ui.tools.find.node.get_untracked().unwrap();
        let split = bounds(right);
        assert!(split.x >= 208. && split.width > 190.);
        assert!(bounds(left).height > split.height);
        assert!(bounds(find).x >= split.x - 1.);
        for name in ["Move Terminal into Panel", "Move Side Terminal into Panel"] {
            let button = bounds(named_tab_node(app, name));
            assert!(button.width > 0. && button.x + button.width <= 421.);
        }
        set(ui.tools.editor_sessions, vec![]);
        set(ui.tools.editor_id, None);
        settle();
        let single = bounds(right);
        assert!(single.x < 1. && single.width >= 419.);
        let field = bounds(find);
        assert!(field.width > 0. && field.y < single.y && field.x + field.width <= 421.);
        assert!(bounds(named_tab_node(app, "Open Terminal on Left")).width > 0.);
        set(ui.tools.editor_sessions, vec![editor_item()]);
        set(ui.tools.editor_id, Some(37));
        settle();
        assert!((bounds(right).x - split.x).abs() <= 1.);
        assert!(bounds(find).x >= split.x - 1.);
    }

    #[test]
    fn editor_groups_and_split_panel_keep_four_grids_and_one_moving_search_field() {
        use glory::apace::shell::WindowApp;
        use glory::render::{Query, QueryValue};

        let win = WindowApp::new();
        win.renderer().set_viewport(440, 580, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css"),
            "\n",
            include_str!("../ui/terminal_find.css"),
            "\n",
            include_str!("../ui/scm.css"),
            "\n",
            include_str!("../ui/debug.css"),
            "\n",
            include_str!("../ui/problems.css"),
            "\n",
            include_str!("../ui/jobs.css"),
            include_str!("../ui/test_results.css"),
            "\n",
            include_str!("../ui/merge.css"),
            "\n",
            include_str!("../ui/merge_snapshot.css"),
            "\n",
            include_str!("../ui/hierarchy.css"),
            "\n",
            include_str!("../ui/inlay.css"),
            "\n",
            include_str!("../ui/console.css")
        ));
        let app = win.app();
        let ui = Ui::new(app.scope());
        let layout = "workbench blank collapsed";
        set(ui.layout, layout.into());
        set(ui.tools.panel_kind, "terminal".into());
        win.mount(workbench(ui, Bus::for_ui_tests())).unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |id| {
            let (tx, rx) = std::sync::mpsc::channel();
            app.scope()
                .request(Query::Bounds(id), move |r| {
                    if let Ok(QueryValue::Bounds(rect)) = r {
                        tx.send(rect).unwrap();
                    }
                })
                .unwrap();
            settle();
            rx.try_recv().unwrap()
        };
        settle();
        let grids = ui.tools.panes.map(|p| p.grid.get_untracked().unwrap());
        let [left, right, upper, side] = grids;
        let panel = bounds(left);
        for name in [
            "New Terminal in New Window",
            "Move Terminal into Editor",
            "Move Terminal into New Window",
            "Hide Panel",
        ] {
            let button = bounds(named_tab_node(app, name));
            assert!(
                button.width > 0. && button.x + button.width <= 441.,
                "{name}: {button:?}"
            );
        }
        set(ui.tools.editor_sessions, vec![editor_item()]);
        set(ui.tools.editor_id, Some(37));
        set(ui.tools.panel_open, false);
        set(ui.tools.focus_side, 2);
        settle();
        let editor = bounds(upper);
        assert!(panel.height > 0. && editor.height > panel.height * 2.);
        let close = bounds(named_tab_node(app, "Close Terminal: PowerShell"));
        let move_down = bounds(named_tab_node(app, "Move Terminal into Panel"));
        assert!(close.width > 0. && close.x + close.width <= move_down.x);
        assert!(move_down.width > 0. && move_down.x + move_down.width <= 441.);
        for mode in ["split", "diffing", "merging", "snapshot-open"] {
            set(ui.layout, format!("workbench collapsed {mode}"));
            settle();
            assert!((bounds(upper).height - editor.height).abs() <= 1.);
        }
        set(ui.tools.find.open, true);
        settle();
        assert!((editor.height - bounds(upper).height - 35.).abs() <= 1.);
        let find = ui.tools.find.node.get_untracked().unwrap();
        assert!(bounds(find).y < bounds(upper).y);
        set(ui.tools.panel_open, true);
        set(ui.tools.split_focus, Some(1));
        settle();
        let [a, b, e, _] = grids.map(bounds);
        assert!(a.height > 0. && b.height == a.height && b.x >= a.x + a.width - 1.);
        assert!(a.y > e.y + e.height && e.height > a.height);
        assert!(bounds(find).y < e.y);
        set(ui.tools.focus_side, 1);
        settle();
        let lower_find = bounds(find);
        let expanded = bounds(upper);
        assert!((expanded.height - e.height - 35.).abs() <= 1.);
        assert!(lower_find.y >= expanded.y + expanded.height - 1.);
        assert!(lower_find.height > 0. && lower_find.y + lower_find.height <= bounds(right).y);
        assert_eq!(ui.tools.find.node.get_untracked(), Some(find));
        let mut side_item = editor_item();
        side_item.label = "Bash".into();
        side_item.action = Action::Cmd("termEditorSelect:59".into());
        set(ui.tools.side_editor_sessions, vec![side_item]);
        set(ui.tools.side_editor_id, Some(59));
        set(ui.tools.focus_side, 3);
        settle();
        let [a, b, main, secondary] = grids.map(bounds);
        assert!(secondary.width > 100. && secondary.x >= main.x + main.width - 1.);
        assert!((main.width - secondary.width).abs() <= 2.);
        assert!((main.height - secondary.height - 35.).abs() <= 1.);
        assert!(a.y >= secondary.y + secondary.height && a.y == b.y);
        let input = bounds(find);
        assert!(input.width > 0. && input.y < secondary.y && input.x >= secondary.x - 1.);
        assert!(input.x + input.width <= secondary.x + secondary.width + 1.);
        let side_close = bounds(named_tab_node(app, "Close Terminal: Bash"));
        assert!(side_close.x >= secondary.x - 1. && side_close.width > 0.);
        assert_eq!(
            ui.tools.panes[3].ime.get_untracked(),
            Some(named_tab_node(app, "Side terminal editor input"))
        );
        // At a narrow window width both editors should remain above each
        // tool's own tab strip, even when panel sessions are only retained.
        let hide_panel = named_tab_node(app, "Hide Panel");
        for (kind, slot) in [
            ("problems", 2),
            ("tasks", 3),
            ("test-results", 2),
            ("console", 2),
            ("inspect", 3),
        ] {
            set(ui.tools.panel_kind, kind.to_owned());
            set(ui.tools.focus_side, slot);
            settle();
            let button = bounds(hide_panel);
            assert!(
                button.width > 0. && button.x + button.width <= 441.,
                "{kind}: {button:?}"
            );
            for id in [upper, side] {
                let grid = bounds(id);
                assert!(grid.width > 100. && grid.height > 0., "{kind}: {grid:?}");
                assert!(
                    grid.y + grid.height <= button.y + 1.,
                    "{kind}: {grid:?}, {button:?}"
                );
            }
            let target = bounds(grids[slot]);
            let field = bounds(find);
            assert!(field.width > 0. && field.x >= target.x - 1.);
            assert!(field.x + field.width <= target.x + target.width + 1.);
            assert!(field.y + field.height <= target.y + 1.);
            assert_eq!(ui.tools.find.node.get_untracked(), Some(find));
            assert_eq!(
                ui.tools.panes.map(|p| p.grid.get_untracked().unwrap()),
                grids
            );
        }
        set(ui.tools.panel_kind, String::new());
        settle();
        assert!(bounds(upper).height > main.height && bounds(side).height > secondary.height);
        set(ui.tools.panel_kind, "terminal".into());
        settle();
        assert_eq!(grids.map(bounds), [a, b, main, secondary]);
        set(ui.tools.focus_side, 2);
        win.renderer().set_viewport(1000, 720, 1.).unwrap();
        settle();
        let larger = bounds(side);
        assert!(larger.width > secondary.width && larger.height > secondary.height);
        let input = bounds(find);
        assert!(input.x + input.width <= larger.x + 1. && input.y < bounds(upper).y);
        set(ui.layout, "workbench collapsed split".into());
        set(ui.tools.editor_id, None);
        set(ui.tools.focus_side, 3);
        settle();
        let code = bounds(ui.code.get_untracked().unwrap());
        let peer = bounds(ui.peer_code.get_untracked().unwrap());
        assert!(code.width > 0. && peer.width > 0.);
        assert!(code.x + code.width <= peer.x + 1.);
        assert!(peer.x + peer.width <= bounds(side).x + 1.);
        assert!(bounds(find).x >= bounds(side).x - 1.);
        assert_eq!(ui.tools.find.node.get_untracked(), Some(find));
        assert_eq!(
            ui.tools.panes.map(|p| p.grid.get_untracked().unwrap()),
            grids
        );
        set(ui.tools.side_editor_id, None);
        set(ui.tools.side_editor_sessions, vec![]);
        win.renderer().set_viewport(440, 580, 1.).unwrap();
        set(ui.tools.find.open, false);
        set(ui.tools.focus_side, 0);
        set(ui.tools.split_focus, None);
        set(ui.layout, layout.into());
        set(ui.tools.editor_id, None);
        set(ui.tools.editor_sessions, vec![]);
        settle();
        assert_eq!(ui.tools.panes[0].grid.get_untracked(), Some(left));
        assert!((bounds(left).height - panel.height).abs() <= 1.);
    }

    #[test]
    fn terminal_context_uses_the_clicked_session_and_viewport_position() {
        use glory::render::{ContextPoint, ContextSource};
        let app = glory::App::memory();
        let events = app.scope().cage(Vec::new());
        let tab = |session, name: &'static str| {
            tab_region(
                session,
                "term-tab-region",
                format!("tab {name}"),
                sapid::button().name(name).label("same shell"),
                app.scope().cage(Vec::new()),
                move |action| events.revise(|items| items.push(action)),
            )
        };
        app.mount(view().fill((tab(37, "left"), tab(93, "right"))))
            .unwrap();
        for (name, source) in [
            ("right", ContextSource::Pointer),
            ("left", ContextSource::Keyboard),
        ] {
            assert!(
                app.dispatch(
                    named_tab_node(&app, &format!("tab {name}")),
                    Event::ContextMenu {
                        from: named_tab_node(&app, name),
                        source,
                        point: ContextPoint { x: 77.9, y: 302.1 },
                    }
                )
                .unwrap()
            );
        }
        assert!(
            events.get_untracked()
                == [
                    Action::TerminalTabMenu(93, 78, 302),
                    Action::TerminalTabMenu(37, 78, 302),
                ]
        );
    }

    #[test]
    fn tab_and_title_render_custom_icons_and_color_only_updates() {
        let app = glory::App::memory();
        let tools = Tools::new(app.scope());
        let bus = Bus::for_ui_tests();
        let style = |color| TabStyle {
            icon: Some("rust".into()),
            color: Some(color),
            name: Some("build".into()),
        };
        let item = |id, active, icon: &str| Item {
            label: format!("{id}  build"),
            detail: "repo".into(),
            icon: icon.into(),
            active,
            depth: 0,
            action: Action::Cmd(format!("termSelect:{id}")),
        };
        set(
            tools.sessions,
            vec![item(11, true, "terminal"), item(22, false, "info")],
        );
        set(tools.title, "build".into());
        app.mount(view().fill((
            tab_heading(
                tools.product_icons,
                tools.title_tab,
                tools.title,
                false,
                tools.bells,
                &bus,
            ),
            tools.session_list(&bus),
        )))
        .unwrap();
        for color in ["Red", "Green"] {
            set(tools.title_tab, Some((11, style(color))));
            set(
                tools.tab_styles,
                vec![(11, style(color)), (22, TabStyle::default())],
            );
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            named_tab_node(&app, "Terminal title");
            named_tab_node(&app, "Terminal tab 22  build · repo");
            let tree = app.tree();
            let mut stack = tree.roots().to_vec();
            let mut icons = 0;
            let mut unread = false;
            while let Some(id) = stack.pop() {
                let node = tree.node(id).unwrap();
                stack.extend_from_slice(&node.children);
                let d = node.descriptor.view();
                if let glory::render::Props::Text(t) = d.props {
                    if t.content == glyph("rust") {
                        icons += 1;
                        assert_eq!(d.style, &Style::new().color(terminal_tint(color)));
                    }
                    unread |= t.content == "●";
                }
            }
            assert_eq!(icons, 2);
            assert!(unread);
        }
    }

    fn selection_bounds() -> Rect {
        Rect {
            x: 86.,
            y: 94.,
            width: 28. + 10. * CW,
            height: 12. + 3. * RH,
        }
    }

    fn pointer(col: f64, row: usize) -> (f64, f64) {
        (100. + CW * col, 100. + RH * (row as f64 + 0.5))
    }

    #[test]
    fn selection_freezes_zoom_for_drag_scroll_and_html() {
        let m = Metrics::new(28.);
        let bounds = Rect {
            x: 72.,
            y: 42.,
            width: 28. + 10. * m.cw,
            height: 12. + 3. * m.rh,
        };
        let pointer =
            |col: f64, row: f64| (bounds.x + 14. + m.cw * col, bounds.y + 6. + m.rh * row);
        let buffer = Buffer::from_ansi(
            3,
            10,
            32,
            "older\r\nzero\r\na界b\r\nlast".as_bytes(),
            17,
            12,
        );
        let mut sel =
            TerminalSelection::with_metrics(buffer, bounds, pointer(1.25, 1.25), Kind::Simple, m);
        assert_eq!(sel.anchor.point, (19, 1));
        sel.extend(pointer(2.75, 1.25));
        assert_eq!(sel.range(1), Some((1, 3)));
        assert_eq!(sel.text(), "界");
        assert!(sel.html().unwrap().contains("font-size: 28px;"));
        assert_eq!(sel.edge(bounds.y - m.rh * 1.5), 2);
        assert_eq!(sel.edge(bounds.y + bounds.height + m.rh * 1.25), -2);
        assert!(sel.scroll(1, pointer(0.25, 0.25)));
        assert_eq!(sel.text(), "older\nzero\na");
    }

    #[test]
    fn word_and_line_presses_span_soft_wraps_before_any_drag() {
        let capture = || Buffer::from_ansi(3, 10, 20, b"abcdefghijKLM\r\ntail", 58, 2);
        let start = pointer(0.25, 1);
        let mut word =
            TerminalSelection::with_kind(capture(), selection_bounds(), start, Kind::Semantic);
        assert!(!word.empty());
        assert_eq!(word.text(), "abcdefghijKLM");
        assert_eq!(word.range(0), Some((0, 10)));
        assert_eq!(word.range(1), Some((0, 3)));
        assert_eq!(word.range(2), None);
        let mut lines =
            TerminalSelection::with_kind(capture(), selection_bounds(), start, Kind::Lines);
        assert_eq!(lines.text(), "abcdefghijKLM\n");
        assert_eq!(lines.range(0), Some((0, 10)));
        assert_eq!(lines.range(1), Some((0, 10)));
        assert_eq!(lines.range(2), None);
    }

    #[test]
    fn crossing_half_a_cell_expands_a_wide_character_and_reversing_clears_it() {
        let buffer = Buffer::from_ansi(3, 10, 20, "a界b".as_bytes(), 71, 4);
        let mut sel = TerminalSelection::new(buffer, selection_bounds(), pointer(2.25, 0));
        sel.extend(pointer(2.49, 0));
        assert!(sel.empty());
        assert_eq!(sel.text(), "");
        sel.extend(pointer(2.5, 0));
        assert_eq!(sel.range(0), Some((1, 3)));
        assert_eq!(sel.text(), "界");
        sel.extend(pointer(2.1, 0));
        assert!(sel.empty());
        assert_eq!(sel.range(0), None);
    }

    #[test]
    fn reverse_block_drag_paints_the_same_columns_as_copy_on_each_line() {
        let app = glory::App::memory();
        let pane = TerminalPane::new(app.scope());
        let buffer = Buffer::from_ansi(3, 10, 20, "ab界cd\r\n012345\r\nuvwxyz".as_bytes(), 101, 5);
        let mut block =
            TerminalSelection::with_kind(buffer, selection_bounds(), pointer(4.9, 2), Kind::Block);
        block.extend(pointer(3.1, 0));
        let cached = block.selected;
        pane.frame(block.frame.clone(), false, Some(&block));
        let rows = pane.rows.get_untracked();
        assert_eq!(rows[0].selection, Some((2, 5)));
        assert_eq!(rows[1].selection, Some((3, 5)));
        assert_eq!(rows[2].selection, Some((3, 5)));
        assert_eq!(block.text(), "界c\n34\nxy");
        assert_eq!(block.selected, cached);
    }

    #[test]
    fn select_all_keeps_the_frozen_view_while_covering_scrollback() {
        let capture =
            || Buffer::from_ansi(3, 10, 20, b"zero\r\none\r\ntwo\r\nthree\r\nfour", 44, 10);
        let mut sel = TerminalSelection::new(capture(), selection_bounds(), pointer(1., 1));
        assert!(sel.scroll(1, pointer(3.2, 0)));
        let before = sel.frame.clone();
        sel.select_all();
        assert_eq!(sel.frame, before);
        assert_eq!(sel.range(0), Some((0, 10)));
        assert_eq!(sel.range(2), Some((0, 10)));
        assert_eq!(sel.text(), "zero\none\ntwo\nthree\nfour");
        let mut all = TerminalSelection::all(capture(), selection_bounds());
        assert_eq!(all.frame.top, 46);
        assert_eq!(all.text(), sel.text());
        assert_eq!(all.selected, sel.selected);
    }

    #[test]
    fn mouse_reports_follow_cell_edges_and_clamp_captured_pointers() {
        let bounds = Rect {
            x: 310.,
            y: 120.,
            width: 28. + CW * 40.,
            height: 12. + RH * 8.,
        };
        let point = |x, y| (bounds.x + 14. + CW * x, bounds.y + 6. + RH * y);
        let cell = |x, y| TerminalSelection::mouse_cell(bounds, point(x, y), 8, 40);
        assert_eq!(cell(0.99, 0.99), (0, 0));
        assert_eq!(cell(1., 1.), (1, 1));
        assert_eq!(cell(32.9, 3.6), (3, 32));
        let frame = Frame {
            top: 21,
            cols: 40,
            lines: vec![vec![]; 8],
            ..Default::default()
        };
        let anchor =
            |x, y| TerminalSelection::anchor(&frame, bounds, point(x, y), Metrics::default());
        assert_eq!(
            anchor(32.9, 3.6),
            Anchor {
                point: (24, 32),
                right: true
            }
        );
        assert_eq!(
            anchor(32.49, 3.6),
            Anchor {
                point: (24, 32),
                right: false
            }
        );
        assert_eq!(
            anchor(32.5, 3.6),
            Anchor {
                point: (24, 32),
                right: true
            }
        );
        assert_eq!(
            anchor(-80., 100.),
            Anchor {
                point: (28, 0),
                right: false
            }
        );
        assert_eq!(
            anchor(200., -70.),
            Anchor {
                point: (21, 39),
                right: true
            }
        );
        assert_eq!(cell(-80., 100.), (7, 0));
        assert_eq!(cell(200., -70.), (0, 39));
        assert_eq!(cell(40., 8.), (7, 39));
        assert_eq!(
            TerminalSelection::mouse_cell(bounds, point(32., 6.), 3, 18),
            (2, 17)
        );
        assert_eq!(
            TerminalSelection::mouse_cell(bounds, point(2., 3.), 0, 0),
            (0, 0)
        );
    }

    #[test]
    fn frozen_drag_spans_scrollback_and_preserves_absolute_hits() {
        let win = glory::apace::shell::WindowApp::new();
        let pane = TerminalPane::new(win.app().scope());
        let buffer = Buffer::from_ansi(
            3,
            10,
            32,
            b"zero\r\none\r\ntwo\r\nthree\r\nfour\r\nfive",
            17,
            8,
        );
        let bounds = Rect {
            x: 0.,
            y: 0.,
            width: 28. + 10. * CW,
            height: 12. + 3. * RH,
        };
        let mut selection = TerminalSelection::new(buffer, bounds, (14. + 4. * CW, 7. + 2. * RH));
        assert_eq!(selection.frame.top, 20);
        assert!(selection.scroll(3, (14., 7. + RH)));
        selection.frame.marks.push(crate::terminal::marks::Mark {
            row: 18,
            exit: Some(0),
            ..Default::default()
        });
        assert_eq!(selection.range(0), None);
        assert_eq!(selection.range(1), Some((0, 10)));
        assert_eq!(selection.text(), "one\ntwo\nthree\nfour\nfive");
        pane.decorated_frame(
            selection.frame.clone(),
            false,
            Some(&selection),
            &[
                Hit {
                    start: (16, 8),
                    end: (17, 3),
                },
                Hit {
                    start: (18, 1),
                    end: (19, 2),
                },
            ],
            Some(1),
            Some(18),
        );
        let rows = pane.rows.get_untracked();
        assert_eq!(rows[0].hits, [(0, 3, false)]);
        assert_eq!(rows[1].hits, [(1, 10, true)]);
        assert!(rows[1].flash);
        assert_eq!(rows[1].mark, Some("term-mark passed"));
        assert_eq!(rows[2].hits, [(0, 2, true)]);
        assert!(selection.scroll(-3, (14., 7.)));
        assert_eq!(selection.text(), "three\nfour\nfive");
    }
    #[test]
    fn terminal_selection_uses_grid_columns_and_preserves_hard_breaks() {
        let buffer = Buffer::from_ansi(
            3,
            10,
            20,
            "abc  好xyze\u{301}f  \r\n 777".as_bytes(),
            123,
            1,
        );
        let bounds = Rect {
            x: 14.,
            y: 17.,
            width: 28. + 10. * CW,
            height: 12. + 3. * RH,
        };
        let mut sel = TerminalSelection::new(buffer, bounds, (28. + 3. * CW, 24. + 2. * RH));
        assert!(sel.empty());
        sel.extend((28. + CW, 24.));
        assert_eq!(sel.text(), "bc  好xyze\u{301}f\n 77");
        assert_eq!(sel.range(2), Some((0, 3)));
        sel.extend((0., 0.));
        assert_eq!(sel.range(0), Some((0, 10)));
    }
}
