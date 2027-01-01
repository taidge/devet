//! Debug Console. Keep the controlled inputs and scroll host mounted while
//! replacing only changed rows. Callbacks capture the displayed session.
use super::*;
use crate::console::{Category, Options, Row, SuggestRow, View as ConsoleView, paint};
use crate::dap::{ConsoleColor, ConsoleEntry, ConsoleKind, ConsoleSpan, ConsoleStyle};
use crate::product_icon_ui::{Icons as ConsoleIcons, picture, symbol};
use std::ops::Range;
use unicode_width::UnicodeWidthStr;

#[derive(Clone, Copy)]
pub(crate) struct ConsoleUi {
    icons: ConsoleIcons,
    pub(crate) input: Node,
    pub(crate) expression: Cage<String>,
    pub(crate) find: Node,
    pub(crate) query: Cage<String>,
    pub(crate) filter_node: Node,
    pub(crate) filter_text: Cage<String>,
    pub(crate) filter_open: Cage<bool>,
    pub(crate) list: Node,
    pub(crate) suggestions: Cage<Vec<SuggestRow>>,
    rows: Cage<Vec<(u64, Row, usize)>>,
    controls: Cage<Vec<Controls>>,
    message: Cage<String>,
    error: Cage<bool>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
struct Controls {
    epoch: u64,
    options: Options,
    follow: bool,
    older: bool,
    newer: bool,
    can_eval: bool,
    can_navigate: bool,
}

impl ConsoleUi {
    #[cfg(test)]
    pub(super) fn new(s: &Scope) -> Self {
        Self::with_icons(s, s.cage(Default::default()))
    }

    pub(super) fn with_icons(s: &Scope, icons: ConsoleIcons) -> Self {
        Self {
            icons,
            input: s.cage(None),
            expression: s.cage(String::new()),
            find: s.cage(None),
            query: s.cage(String::new()),
            filter_node: s.cage(None),
            filter_text: s.cage(String::new()),
            filter_open: s.cage(false),
            list: s.cage(None),
            suggestions: s.cage(vec![]),
            rows: s.cage(vec![]),
            controls: s.cage(vec![Controls::default()]),
            message: s.cage(String::new()),
            error: s.cage(false),
        }
    }

    pub(crate) fn update(self, v: ConsoleView) {
        set(self.message, v.message);
        set(self.error, v.error);
        set(
            self.controls,
            vec![Controls {
                epoch: v.epoch,
                options: v.options,
                follow: v.follow,
                older: v.older,
                newer: v.newer,
                can_eval: v.can_eval,
                can_navigate: v.can_navigate,
            }],
        );
        let mut budget: usize = 512;
        // Each ANSI span can introduce two boundaries. Unstyled rows cost
        // nothing and highlighting has its own independent allowance.
        let colored = v.rows.iter().filter(|r| !r.entry.spans.is_empty()).count();
        let ansi_limit = (3200 / colored.max(1)).min(48);
        let decorated = |r: &Row| !r.highlights.is_empty() || !r.source_highlights.is_empty();
        let mut remaining = v.rows.iter().filter(|r| decorated(r)).count();
        let rows = v
            .rows
            .into_iter()
            .map(|mut row| {
                if decorated(&row) {
                    let limit = (budget / remaining).clamp(1, 32);
                    compact(&mut row, limit);
                    budget =
                        budget.saturating_sub(row.highlights.len() + row.source_highlights.len());
                    remaining -= 1;
                }
                let ansi = ansi_limit.min(2 * row.entry.spans.len());
                (v.epoch, row, ansi)
            })
            .collect();
        set(self.rows, rows);
    }

    /// F3 may select a hit well beyond the right edge. Leave around 18
    /// columns of context before the match, accounting for row controls.
    pub(crate) fn offset(self) -> f64 {
        self.rows.with_untracked(|rows| {
            rows.iter()
                .find_map(|(_, row, _)| {
                    let width = if let Some(current) = &row.source_current {
                        prefix_width(0., row.entry.count)
                            + 3.
                            + source_width(row.source_label.get(..current.start)?)
                    } else {
                        let prefix = row.entry.text.get(..row.current.as_ref()?.start)?;
                        prefix_width(link_width(row), row.entry.count) + text_width(prefix)
                    };
                    Some(if width < 32. * CELL {
                        0.
                    } else {
                        width - 18. * CELL
                    })
                })
                .unwrap_or(0.)
        })
    }

    pub(super) fn widget(self, bus: &Bus) -> impl Widget {
        let input = field(
            self.input,
            self.expression,
            "Evaluate in paused frame",
            bus,
            Focus::Console,
        );
        let find = field(
            self.find,
            self.query,
            "Find in console",
            bus,
            Focus::ConsoleFind,
        );
        let filter = field(
            self.filter_node,
            self.filter_text,
            "Filter output (text, !exclude)",
            bus,
            Focus::ConsoleFilter,
        );
        let bus = bus.clone();
        self.panel(input, find, filter, move |a| bus.send(a))
    }

    fn panel(
        self,
        input: impl Widget,
        find: impl Widget,
        filter: impl Widget,
        send: impl Fn(Action) + Clone + 'static,
    ) -> impl Widget {
        let search = send.clone();
        let browse = send.clone();
        let lines = send.clone();
        let accept = send.clone();
        let trigger = send.clone();
        let filters = send.clone();
        view()
            .class("console-host")
            .role(glory::render::Role::Group)
            .name("Debug Console")
            .fill((
                view().class("dc-toolbar").fill((
                    view().class("dc-search").fill((
                        find,
                        each(self.controls)
                            .key(Clone::clone)
                            .seed(move |c| search_tools(self.icons, c, search.clone())),
                    )),
                    view().class("dc-status").fill((
                        text()
                            .class(self.error.map(|error| {
                                if *error {
                                    "dc-message dc-invalid"
                                } else {
                                    "dc-message"
                                }
                                .to_owned()
                            }))
                            .selectable(true)
                            .content(self.message),
                        each(self.controls)
                            .key(Clone::clone)
                            .seed(move |c| browse_tools(self, c, browse.clone())),
                    )),
                )),
                view()
                    .class(
                        self.filter_open
                            .map(|open| if *open { "dc-filterbar" } else { "hidden" }.to_owned()),
                    )
                    .fill((
                        filter,
                        each(self.controls)
                            .key(Clone::clone)
                            .seed(move |c| filter_tools(self.icons, c, filters.clone())),
                    )),
                // Keep the output viewport stable while paging suggestions.
                // In very short panels the popup may extend over the filter
                // bar rather than shrinking a choice below a readable height.
                view().class("dc-stage").fill((
                    view()
                        .class("dc-list scroll")
                        .node_ref(self.list)
                        .role(glory::render::Role::Group)
                        .name("Debug Console output")
                        .fill(
                            each(self.rows)
                                .key(Clone::clone)
                                .seed(move |(epoch, row, ansi)| {
                                    output(self.icons, epoch, row, ansi, lines.clone())
                                }),
                        ),
                    view()
                        .class(self.suggestions.map(|rows| {
                            if rows.is_empty() {
                                "hidden"
                            } else {
                                "dc-completions"
                            }
                            .to_owned()
                        }))
                        .role(glory::render::Role::Group)
                        .name("Debug Console completions")
                        .style(self.suggestions.map(|rows| {
                            Style::new().min_height(Length::Px(4. + 17. * rows.len() as f64))
                        }))
                        .fill(
                            each(self.suggestions)
                                .key(Clone::clone)
                                .seed(move |row| suggestion(row, accept.clone())),
                        ),
                )),
                view().class("dc-prompt").fill((
                    picture(
                        self.icons,
                        "debug-console-evaluation-prompt",
                        15.,
                        |s| s.foreground,
                        || text().class("dc-chevron").content("›"),
                    ),
                    input,
                    each(self.controls).key(Clone::clone).seed(move |c| {
                        button(c.epoch, None, "suggest", trigger.clone())
                            .class("dc-btn dc-suggest")
                            .focus(glory::render::FocusMode::Programmatic)
                            .name("Suggest completions (Ctrl+Space)")
                            .fill(symbol(self.icons, "lightbulb", "Suggest"))
                    }),
                    each(self.controls).key(Clone::clone).seed(move |c| {
                        button(c.epoch, None, "eval", send.clone())
                            .class("dc-eval")
                            .name("Evaluate expression (Enter)")
                            .fill(symbol(
                                self.icons,
                                "debug-console-evaluation-input",
                                "Evaluate",
                            ))
                            .enabled(c.can_eval)
                    }),
                )),
            ))
    }
}

fn suggestion(row: SuggestRow, send: impl Fn(Action) + 'static) -> sapid::Button {
    let source = if row.history { "History" } else { "Debugger" };
    let label = row.label.replace(char::is_control, " ");
    let detail = row.detail.replace(char::is_control, " ");
    let number = row.index + 1;
    sapid::button()
        .unstyled()
        .focus(glory::render::FocusMode::Programmatic)
        .class(if row.selected {
            "dc-choice selected"
        } else {
            "dc-choice"
        })
        .pressed(row.selected)
        .name(format!("Insert {source} suggestion {number}, {label}"))
        .fill((
            text()
                .class(if row.history {
                    "dc-origin history"
                } else {
                    "dc-origin"
                })
                .content(source),
            text().class("dc-symbol").content(label),
            text().class("dc-description").content(detail),
        ))
        .on_press(move || send(Action::ConsoleSuggest(row.epoch, row.index)))
}

fn button(
    epoch: u64,
    id: Option<u64>,
    command: &'static str,
    send: impl Fn(Action) + 'static,
) -> sapid::Button {
    sapid::button()
        .unstyled()
        .on_press(move || send(Action::Console(epoch, id, command)))
}

fn toggle(
    c: Controls,
    command: &'static str,
    label: &'static str,
    name: &str,
    on: bool,
    send: impl Fn(Action) + 'static,
) -> sapid::Button {
    button(c.epoch, None, command, send)
        .class(if on { "dc-btn active" } else { "dc-btn" })
        .pressed(on)
        .name(format!("{name}, {}", if on { "on" } else { "off" }))
        .label(label)
}

fn search_tools(
    icons: ConsoleIcons,
    c: Controls,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let o = c.options;
    view().class("dc-actions").fill((
        toggle(c, "case", "Aa", "Match case", o.case, send.clone()),
        toggle(
            c,
            "regex",
            ".*",
            "Regular expression",
            o.regex,
            send.clone(),
        ),
        toggle(c, "fuzzy", "Fuzzy", "Fuzzy match", o.fuzzy, send.clone()),
        toggle(
            c,
            "sourceFind",
            "Files",
            "Search source file names",
            o.source,
            send.clone(),
        ),
        toggle(
            c,
            "filter",
            "Hits only",
            "Show matching lines only",
            o.filter,
            send.clone(),
        ),
        button(c.epoch, None, "prev", send.clone())
            .class("dc-btn dc-icon")
            .fill(symbol(icons, "arrow-up", glyph("prev")))
            .name("Previous match (Shift+F3)")
            .enabled(c.can_navigate),
        button(c.epoch, None, "next", send)
            .class("dc-btn dc-icon")
            .fill(symbol(icons, "arrow-down", glyph("next")))
            .name("Next match (F3)")
            .enabled(c.can_navigate),
    ))
}

fn filter_tools(
    icons: ConsoleIcons,
    c: Controls,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    view().class("dc-actions").fill((
        button(c.epoch, None, "prevFilter", send.clone())
            .class("dc-btn dc-icon")
            .fill(symbol(icons, "arrow-up", glyph("prev")))
            .name("Previous output filter"),
        button(c.epoch, None, "nextFilter", send.clone())
            .class("dc-btn dc-icon")
            .fill(symbol(icons, "arrow-down", glyph("next")))
            .name("Next output filter"),
        button(c.epoch, None, "clearFilter", send.clone())
            .class("dc-btn")
            .label("Clear")
            .name("Clear output filter"),
        button(c.epoch, None, "clearHistory", send)
            .class("dc-btn")
            .label("Clear history")
            .name("Clear output filter history"),
    ))
}

fn browse_tools(
    ui: ConsoleUi,
    c: Controls,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let label = match c.options.category {
        Category::All => "All",
        Category::Stdout => "Stdout",
        Category::Stderr => "Stderr",
        Category::Console => "Console",
        Category::Repl => "REPL",
    };
    let mut actions = view().class("dc-actions").fill((
        button(c.epoch, None, "showFilter", send.clone())
            .name("Toggle output filter")
            .pressed(ui.filter_open)
            .class(ui.filter_open.map(move |open| {
                if *open || !ui.filter_text.get().is_empty() {
                    "dc-btn active"
                } else {
                    "dc-btn"
                }
                .to_owned()
            }))
            .label(ui.filter_text.map(|value| {
                if value.is_empty() {
                    "Filter"
                } else {
                    "Filter •"
                }
                .to_owned()
            })),
        button(c.epoch, None, "category", send.clone())
            .class(if c.options.category == Category::All {
                "dc-btn dc-category"
            } else {
                "dc-btn dc-category active"
            })
            .name(format!("Cycle output category, {label}"))
            .label(format!("{label} ›")),
    ));
    if c.older {
        actions = actions.fill(
            button(c.epoch, None, "older", send.clone())
                .class("dc-btn dc-page")
                .name("Show older output")
                .fill(symbol(ui.icons, "chevron-left", "‹")),
        );
    }
    if c.newer {
        actions = actions.fill(
            button(c.epoch, None, "newer", send.clone())
                .class("dc-btn dc-page")
                .name("Show newer output")
                .fill(symbol(ui.icons, "chevron-right", "›")),
        );
    }
    actions.fill((
        toggle(
            c,
            "follow",
            "Follow",
            "Follow latest output",
            c.follow,
            send.clone(),
        ),
        button(c.epoch, None, "copy", send.clone())
            .class("dc-btn dc-icon")
            .name("Copy all filtered output")
            .fill(symbol(ui.icons, "copy", "\u{e8c8}")),
        button(c.epoch, None, "clear", send)
            .class("dc-btn dc-icon")
            .name("Clear Debug Console")
            .fill(symbol(ui.icons, "debug-console-clear-all", glyph("trash"))),
    ))
}

// The search model retains all hits. Merge adjacent paint ranges, then
// bound widget count for dense regular expressions without dropping text
// or the current match on a long line.
fn compact(row: &mut Row, limit: usize) {
    compact_field(&row.entry.text, &mut row.highlights, row.current.as_ref());
    compact_field(
        &row.source_label,
        &mut row.source_highlights,
        row.source_current.as_ref(),
    );
    // Fuzzy navigation selects a whole subsequence. Budget only the
    // non-selected runs after reserving every segment of that subsequence.
    let mut spare = limit;
    for (runs, current) in [
        (&row.highlights, &row.current),
        (&row.source_highlights, &row.source_current),
    ] {
        spare = spare.saturating_sub(
            runs.iter()
                .filter(|r| is_current(r, current.as_ref()))
                .count(),
        );
    }
    for (runs, current) in [
        (&mut row.source_highlights, &row.source_current),
        (&mut row.highlights, &row.current),
    ] {
        runs.retain(|r| {
            if is_current(r, current.as_ref()) {
                return true;
            }
            if spare == 0 {
                return false;
            }
            spare -= 1;
            true
        });
    }
}

fn is_current(range: &Range<usize>, current: Option<&Range<usize>>) -> bool {
    current.is_some_and(|hit| hit.start <= range.start && range.end <= hit.end)
}

fn compact_field(content: &str, runs: &mut Vec<Range<usize>>, current: Option<&Range<usize>>) {
    let mut kept: Vec<Range<usize>> = Vec::new();
    for range in runs.drain(..) {
        if range.is_empty() || content.get(range.clone()).is_none() {
            continue;
        }
        if let Some(previous) = kept.last_mut() {
            if range.start < previous.end {
                continue;
            }
            if range.start == previous.end
                && is_current(&range, current) == is_current(previous, current)
            {
                previous.end = range.end;
                continue;
            }
        }
        kept.push(range);
    }
    *runs = kept;
}

fn tone(kind: ConsoleKind) -> (&'static str, &'static str) {
    match kind {
        ConsoleKind::Stdout => ("out", "out"),
        ConsoleKind::Stderr => ("err", "err"),
        ConsoleKind::Important => ("important", "!"),
        ConsoleKind::Console => ("log", "log"),
        ConsoleKind::Input => ("input", "›"),
        ConsoleKind::Result => ("result", "="),
        ConsoleKind::Error => ("error", "!"),
    }
}

// Advance of a 14px Consolas cell.
const CELL: f64 = 14. * 1126. / 2048.;

fn text_width(content: &str) -> f64 {
    advance(0, content) as f64 * CELL
}

fn advance(mut columns: usize, content: &str) -> usize {
    for (index, part) in content.split('\t').enumerate() {
        if index != 0 {
            columns += 8 - columns % 8;
        }
        columns += part.width();
    }
    columns
}

fn source_width(s: &str) -> f64 {
    s.width() as f64 * CELL * 12. / 14.
}

fn link_width(row: &Row) -> f64 {
    let Some(src) = &row.entry.source else {
        return 0.;
    };
    if row.source_highlights.is_empty() {
        return 108.;
    }
    // A highlighted link can't be ellipsized: the match may sit at its end.
    source_width(&row.source_label) + source_width(&format!(":{}", src.line)) + 12.
}

fn prefix_width(link: f64, count: u32) -> f64 {
    let link = if link > 0. { link + 4. } else { 0. };
    let badge = if count > 1 {
        (count.ilog10() + 2) as f64 * 6.6 + 12.
    } else {
        0.
    };
    58. + link + badge
}

fn output(
    icons: ConsoleIcons,
    epoch: u64,
    row: Row,
    ansi: usize,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let link = link_width(&row);
    let ConsoleEntry {
        id,
        kind,
        text: content,
        spans,
        source,
        count,
    } = row.entry;
    let (tone, tag) = tone(kind);
    let selected = if row.current.is_some() || row.source_current.is_some() {
        " current"
    } else {
        ""
    };
    // Force long output into the scrollable extent, including a run of
    // spaces. Native text retains the original string for selection.
    let width = prefix_width(link, count) + text_width(&content) + 16.;
    let mut line = view()
        .class(format!("dc-line dc-{tone}{selected}"))
        .style(Style::new().min_width(Length::Px(width)))
        .fill((
            button(epoch, Some(id), "copy", send.clone())
                .class("dc-copy")
                .name(format!("Copy console line {id}"))
                .fill(symbol(icons, "copy", "\u{e8c8}")),
            text().class("dc-tag").content(tag),
        ));
    if count > 1 {
        line = line.fill(text().class("dc-repeat").content(format!("×{count}")));
    }
    if let Some(src) = source {
        let name = row.source_label;
        let mut parts = if row.source_highlights.is_empty() {
            vec![
                text()
                    .class("dc-source-file")
                    .content(name)
                    .selectable(false),
            ]
        } else {
            painted(
                &name,
                &[],
                &row.source_highlights,
                row.source_current.as_ref(),
                None,
                0,
            )
        };
        parts.push(
            text()
                .class("dc-source-line")
                .selectable(false)
                .content(format!(":{}", src.line)),
        );
        line = line.fill(
            button(epoch, Some(id), "source", send)
                .class("dc-source")
                .style(Style::new().width(Length::Px(link)))
                .name(format!(
                    "Open {}:{}:{}",
                    src.path.display(),
                    src.line,
                    src.column
                ))
                .fill(parts),
        );
    }
    line.fill(painted(
        &content,
        &spans,
        &row.highlights,
        row.current.as_ref(),
        Some(kind),
        ansi,
    ))
}

fn painted(
    content: &str,
    spans: &[ConsoleSpan],
    highlights: &[Range<usize>],
    current: Option<&Range<usize>>,
    kind: Option<ConsoleKind>,
    ansi: usize,
) -> Vec<glory::ui::Text> {
    let mut column = 0;
    paint::runs(content, spans, highlights, current, ansi)
        .into_iter()
        .map(|run| {
            let value = &content[run.range];
            let next = advance(column, value);
            // Conceal before building the native text node. A transparent text
            // color alone would still expose the value via selection or search.
            let visible = if run.style.hidden {
                " ".repeat(next - column)
            } else {
                value.to_owned()
            };
            column = next;
            let mut class = if run.current {
                "dc-run dc-current"
            } else if run.hit {
                "dc-run dc-match"
            } else {
                "dc-run"
            }
            .to_owned();
            let mut part = text().selectable(kind.is_some() && !run.style.hidden);
            if let Some(kind) = kind {
                if run.style != ConsoleStyle::default() {
                    part = part.style(ansi_style(
                        &mut class,
                        run.style,
                        kind,
                        run.hit || run.current,
                    ));
                }
            } else {
                class.push_str(" dc-source-run");
            }
            part.class(class).content(visible)
        })
        .collect()
}

fn color(value: ConsoleColor) -> Color {
    let (r, g, b) = paint::rgb(value);
    Color(r, g, b, 255)
}

// Match the category colors in console.css for SGR 2 and 7 when the
// adapter did not specify an explicit foreground.
fn foreground(kind: ConsoleKind) -> Color {
    match kind {
        ConsoleKind::Console => Color(0xae, 0xbf, 0xd7, 255),
        ConsoleKind::Error | ConsoleKind::Stderr => Color(0xff, 0xa3, 0x9c, 255),
        ConsoleKind::Important => Color(0xff, 0xce, 0x83, 255),
        ConsoleKind::Input => Color(0xa9, 0xcc, 0xff, 255),
        ConsoleKind::Result => Color(0x9d, 0xdf, 0xc6, 255),
        ConsoleKind::Stdout => Color(0xd1, 0xda, 0xea, 255),
    }
}

fn ansi_style(class: &mut String, s: ConsoleStyle, kind: ConsoleKind, matched: bool) -> Style {
    let mut style = Style::new();
    if !matched {
        let mut fg = s.foreground.map(color);
        let mut bg = s.background.map(color);
        if bg.is_none() && s.foreground == Some(ConsoleColor::Indexed(0)) {
            // Terminal black needs contrast over the dark console. Never
            // change an explicit color pair or an adapter's truecolor RGB.
            fg = Some(Color(0x90, 0x99, 0xab, 255));
        }
        if s.inverse {
            (fg, bg) = (
                Some(bg.unwrap_or(Color(0x17, 0x1b, 0x22, 255))),
                Some(fg.unwrap_or_else(|| foreground(kind))),
            );
        }
        if let Some(background) = bg {
            style = style.background(background);
        }
        if s.dim {
            fg.get_or_insert_with(|| foreground(kind)).3 = 128;
        }
        if let Some(c) = fg {
            style = style.color(c);
        }
    }
    if s.hidden {
        return style;
    }
    if s.bold {
        style = style.font_weight(700.);
    }
    if s.italic {
        class.push_str(" dc-italic");
    }
    if s.strike {
        class.push_str(" dc-strike");
    }
    if s.underline {
        if let Some(c) = s.underline_color.filter(|_| !matched) {
            // Glory does not expose an inline text-decoration-color.
            class.push_str(" dc-underline-color");
            style = style.border_color(color(c));
        } else {
            class.push_str(" dc-underline");
        }
    }
    style
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dap::ConsoleSource;
    use glory::render::{Event, Query, QueryValue, Rect};

    fn sample(epoch: u64) -> ConsoleView {
        ConsoleView {
            epoch,
            can_eval: true,
            can_navigate: true,
            follow: true,
            older: true,
            newer: true,
            message: "1 / 2 matches".into(),
            rows: vec![
                Row {
                    entry: ConsoleEntry {
                        id: 71,
                        kind: ConsoleKind::Stderr,
                        text: "失败 foo foo".into(),
                        spans: Vec::new(),
                        count: 3,
                        source: Some(ConsoleSource {
                            script: None,
                            path: "file.rs".into(),
                            line: 5,
                            column: 11,
                        }),
                    },
                    highlights: vec![7..10, 11..14],
                    current: Some(7..10),
                    source_label: "file.rs".into(),
                    ..Default::default()
                },
                Row {
                    entry: ConsoleEntry {
                        id: 72,
                        text: "x".repeat(1024),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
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
        panic!("missing {name}");
    }

    fn panel(ui: ConsoleUi, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let field = |node, value, name: &'static str| {
            sapid::text_field()
                .unstyled()
                .class("field")
                .name(name)
                .node_ref(node)
                .value(value)
        };
        ui.panel(
            field(ui.input, ui.expression, "Evaluate"),
            field(ui.find, ui.query, "Find"),
            field(ui.filter_node, ui.filter_text, "Output filter"),
            send,
        )
    }

    fn completions(epoch: u64) -> Vec<SuggestRow> {
        (8..13)
            .map(|index| SuggestRow {
                epoch,
                index,
                label: "amount".into(),
                detail: "调试器对象\n".repeat(32),
                selected: index == 10,
                history: index == 12,
            })
            .collect()
    }

    #[test]
    fn completion_callbacks_use_the_displayed_generation_and_absolute_index() {
        let app = glory::App::memory();
        let ui = ConsoleUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        let mut v = sample(50);
        v.can_eval = false;
        ui.update(v);
        set(ui.expression, "a.mo".to_owned());
        app.mount(panel(ui, move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let nodes = || [ui.input, ui.find, ui.list].map(|node| node.get_untracked().unwrap());
        let before = nodes();
        let click = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        // The history provider also works when frame evaluation is disabled.
        click("Suggest completions (Ctrl+Space)");
        set(ui.suggestions, completions(91));
        app.flush().unwrap();
        click("Insert Debugger suggestion 11, amount");
        click("Insert History suggestion 13, amount");
        let mut page = completions(92);
        page[2].selected = false;
        page[4].selected = true;
        set(ui.suggestions, page);
        app.flush().unwrap();
        click("Insert History suggestion 13, amount");
        set(ui.suggestions, vec![]);
        app.flush().unwrap();
        assert!(
            calls.get_untracked()
                == [
                    Action::Console(50, None, "suggest"),
                    Action::ConsoleSuggest(91, 10),
                    Action::ConsoleSuggest(91, 12),
                    Action::ConsoleSuggest(92, 12),
                ]
        );
        assert_eq!(nodes(), before);
        assert_eq!(ui.expression.get_untracked(), "a.mo");
    }

    #[test]
    fn controls_track_session_without_replacing_inputs_or_list() {
        let app = glory::App::memory();
        let ui = ConsoleUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        ui.update(sample(9));
        app.mount(panel(ui, move |a| calls.revise(|v| v.push(a))))
            .unwrap();
        let nodes = || [ui.input, ui.find, ui.list].map(|v| v.get_untracked().unwrap());
        let initial = nodes();
        let click = |label| app.dispatch(named(&app, label), Event::Activate).unwrap();
        for label in [
            "Cycle output category, All",
            "Match case, off",
            "Regular expression, off",
            "Fuzzy match, off",
            "Search source file names, off",
            "Show matching lines only, off",
            "Previous match (Shift+F3)",
            "Next match (F3)",
            "Show older output",
            "Show newer output",
            "Follow latest output, on",
            "Copy all filtered output",
            "Clear Debug Console",
        ] {
            click(label);
        }
        click("Open file.rs:5:11");
        click("Copy console line 71");
        set(ui.expression, "amount".to_owned());
        ui.update(sample(10));
        app.flush().unwrap();
        click("Evaluate expression (Enter)");
        click("Copy console line 71");
        let mut expected = vec![];
        for action in [
            "category",
            "case",
            "regex",
            "fuzzy",
            "sourceFind",
            "filter",
            "prev",
            "next",
            "older",
            "newer",
            "follow",
            "copy",
            "clear",
        ] {
            expected.push(Action::Console(9, None, action));
        }
        expected.extend([
            Action::Console(9, Some(71), "source"),
            Action::Console(9, Some(71), "copy"),
            Action::Console(10, None, "eval"),
            Action::Console(10, Some(71), "copy"),
        ]);
        assert!(calls.get_untracked() == expected);
        assert_eq!(nodes(), initial);
        assert_eq!(ui.expression.get_untracked(), "amount");
    }

    #[test]
    fn ansi_respects_explicit_color_pairs_and_search_priority() {
        use ConsoleColor::{Indexed, Rgb};
        let mut class = String::new();
        let mut s = ConsoleStyle {
            foreground: Some(Indexed(0)),
            ..Default::default()
        };
        assert_eq!(
            ansi_style(&mut class, s, ConsoleKind::Stdout, false),
            Style::new().color(Color(0x90, 0x99, 0xab, 255))
        );
        s.background = Some(Rgb(255, 255, 0));
        assert_eq!(
            ansi_style(&mut class, s, ConsoleKind::Stdout, false),
            Style::new()
                .color(color(Indexed(0)))
                .background(Color(255, 255, 0, 255))
        );
        s.inverse = true;
        s.dim = true;
        s.bold = true;
        s.italic = true;
        s.underline = true;
        s.underline_color = Some(Indexed(12));
        s.strike = true;
        assert_eq!(
            ansi_style(&mut class, s, ConsoleKind::Stdout, false),
            Style::new()
                .color(Color(255, 255, 0, 128))
                .background(color(Indexed(0)))
                .font_weight(700.)
                .border_color(color(Indexed(12)))
        );
        assert_eq!(class, " dc-italic dc-strike dc-underline-color");
        class.clear();
        assert_eq!(
            ansi_style(&mut class, s, ConsoleKind::Stderr, true),
            Style::new().font_weight(700.)
        );
        assert_eq!(class, " dc-italic dc-strike dc-underline");
    }

    #[test]
    fn native_search_never_paints_the_hidden_value_even_on_a_selected_hit() {
        let app = glory::App::memory();
        let ui = ConsoleUi::new(app.scope());
        let mut data = sample(41);
        data.rows.truncate(1);
        let row = &mut data.rows[0];
        row.entry.text = "A\t秘@B".into();
        row.entry.spans = vec![
            ConsoleSpan {
                range: 0..1,
                style: ConsoleStyle {
                    foreground: Some(ConsoleColor::Rgb(7, 33, 65)),
                    bold: true,
                    ..Default::default()
                },
            },
            ConsoleSpan {
                range: 1..6,
                style: ConsoleStyle {
                    hidden: true,
                    underline: true,
                    ..Default::default()
                },
            },
        ];
        row.highlights = vec![1..6, 6..7];
        row.current = Some(1..6);
        ui.update(data);
        app.mount(panel(ui, |_| {})).unwrap();
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        let mut saw = [false; 3];
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            stack.extend_from_slice(&node.children);
            let d = node.descriptor.view();
            let glory::render::Props::Text(t) = d.props else {
                continue;
            };
            assert!(!t.content.contains(['秘', '@']));
            let class = d.classes.join(" ");
            if class == "dc-run" && t.content == "A" {
                assert_eq!(
                    d.style,
                    &Style::new().color(Color(7, 33, 65, 255)).font_weight(700.)
                );
                saw[0] = true;
            } else if class.contains("dc-current") {
                assert_eq!(t.content, " ".repeat(10));
                assert!(!t.selectable);
                saw[1] = true;
            } else if class.contains("dc-match") && t.content == "B" {
                saw[2] = true;
            }
        }
        assert_eq!(saw, [true; 3]);
    }

    #[test]
    fn ansi_allowance_is_shared_separately_from_find() {
        let app = glory::App::memory();
        let ui = ConsoleUi::new(app.scope());
        let mut data = sample(42);
        let mut row = Row::default();
        row.entry.text = "ab".repeat(80);
        row.entry.spans = (0..80)
            .map(|i| ConsoleSpan {
                range: 2 * i..2 * i + 1,
                style: ConsoleStyle {
                    bold: true,
                    ..Default::default()
                },
            })
            .collect();
        row.highlights.push(152..155);
        row.current = Some(152..155);
        data.rows = vec![row; 100];
        ui.update(data);
        ui.rows.with_untracked(|rows| {
            assert_eq!(rows.iter().map(|r| r.2).sum::<usize>(), 3200);
            assert!(
                rows.iter().all(
                    |(_, r, budget)| *budget == 32 && r.highlights.last() == r.current.as_ref()
                )
            );
        });
    }

    #[test]
    fn dense_results_preserve_the_active_match_and_original_text() {
        let app = glory::App::memory();
        let ui = ConsoleUi::new(app.scope());
        let mut data = sample(11);
        let row = &mut data.rows[0];
        row.entry.text = "界 ".repeat(200);
        row.highlights = (0..200).map(|n| n * 4..n * 4 + 3).collect();
        row.current = Some(796..799);
        ui.update(data);
        ui.rows.with_untracked(|rows| {
            let r = &rows[0].1;
            assert_eq!(r.entry.text, "界 ".repeat(200));
            assert_eq!(r.highlights.len(), 32);
            assert_eq!(r.highlights.last(), r.current.as_ref());
        });
        assert!(ui.offset() > 4000.);
        let mut r = Row {
            entry: ConsoleEntry {
                text: "abcde".into(),
                ..Default::default()
            },
            highlights: vec![0..1, 1..2, 2..3, 3..4, 4..5],
            current: Some(2..3),
            ..Default::default()
        };
        compact(&mut r, 32);
        assert_eq!(r.highlights, [0..2, 2..3, 3..5]);
        ui.update(ConsoleView::default());
        assert_eq!(ui.offset(), 0.);
    }

    #[test]
    fn fuzzy_runs_survive_the_widget_budget_in_both_fields() {
        let mut row = sample(13).rows.remove(0);
        row.entry.text = "x·x·x·x".into();
        row.current = Some(3..10);
        row.highlights = vec![0..1, 3..4, 6..7, 9..10];
        row.source_highlights = vec![0..1, 5..6];
        compact(&mut row, 1);
        assert_eq!(row.highlights, [3..4, 6..7, 9..10]);
        assert!(row.source_highlights.is_empty());
        assert!(
            row.highlights
                .iter()
                .all(|r| is_current(r, row.current.as_ref()))
        );
        row.source_current = Some(0..7);
        row.current = None;
        row.source_highlights = vec![0..1, 3..4, 6..7];
        compact(&mut row, 1);
        assert_eq!(row.source_highlights, [0..1, 3..4, 6..7]);
        assert!(row.highlights.is_empty());
        assert_eq!(
            painted(
                &row.source_label,
                &[],
                &row.source_highlights,
                row.source_current.as_ref(),
                None,
                0
            )
            .len(),
            5
        );
    }

    #[test]
    fn source_hits_reveal_the_link_and_output_filter_keeps_a_separate_history() {
        let app = glory::App::memory();
        let ui = ConsoleUi::new(app.scope());
        let calls = app.scope().cage(Vec::new());
        let mut data = sample(29);
        let row = &mut data.rows[0];
        row.current = None;
        row.source_label = format!("{}file.rs", "长".repeat(100));
        row.source_highlights = vec![300..301, 305..307];
        row.source_current = Some(300..307);
        ui.update(data);
        assert!(ui.offset() > 1000.);
        set(ui.query, "frs".into());
        app.mount(panel(ui, move |a| calls.revise(|list| list.push(a))))
            .unwrap();
        let nodes =
            || [ui.list, ui.input, ui.find, ui.filter_node].map(|c| c.get_untracked().unwrap());
        let first = nodes();
        let click = |name| app.dispatch(named(&app, name), Event::Activate).unwrap();
        click("Open file.rs:5:11");
        click("Toggle output filter");
        set(ui.filter_open, true);
        set(ui.filter_text, "!noise".into());
        app.flush().unwrap();
        click("Previous output filter");
        click("Next output filter");
        click("Clear output filter");
        click("Clear output filter history");
        set(ui.filter_open, false);
        app.flush().unwrap();
        assert_eq!(nodes(), first);
        assert_eq!(ui.query.get_untracked(), "frs");
        assert!(
            calls.get_untracked()
                == [
                    Action::Console(29, Some(71), "source"),
                    Action::Console(29, None, "showFilter"),
                    Action::Console(29, None, "prevFilter"),
                    Action::Console(29, None, "nextFilter"),
                    Action::Console(29, None, "clearFilter"),
                    Action::Console(29, None, "clearHistory"),
                ]
        );
    }

    #[test]
    fn narrow_panel_scrolls_long_rows_without_pushing_out_search_or_prompt() {
        use glory::apace::shell::WindowApp;
        use std::sync::mpsc;
        let win = WindowApp::new();
        win.renderer().set_viewport(390, 640, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/console.css")
        ));
        let app = win.app();
        let ui = ConsoleUi::new(app.scope());
        ui.update(sample(12));
        win.mount(
            view().class("workbench").fill(
                view()
                    .class("bottom-panel console")
                    .fill((view().class("panel-tabs"), panel(ui, |_| {}))),
            ),
        )
        .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let bounds = |name| -> Rect {
            let (tx, rx) = mpsc::channel();
            app.scope()
                .request(Query::Bounds(named(app, name)), move |result| {
                    if let Ok(QueryValue::Bounds(rect)) = result {
                        let _ = tx.send(rect);
                    }
                })
                .unwrap();
            app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            rx.try_recv().unwrap()
        };
        let find = bounds("Find");
        let category = bounds("Cycle output category, All");
        let list = bounds("Debug Console output");
        let first = bounds("Copy console line 71");
        let second = bounds("Copy console line 72");
        let eval = bounds("Evaluate");
        assert!(
            find.width > 80. && category.x + category.width <= 390.,
            "{find:?} {category:?}"
        );
        assert!(
            (second.y - first.y - 22.).abs() < 1.,
            "{first:?} {second:?}"
        );
        assert!(
            list.height > 70. && list.width <= 390. && find.y + find.height <= list.y,
            "{list:?}"
        );
        assert!(
            eval.width > 195. && eval.y >= list.y + list.height,
            "{eval:?} {list:?}"
        );
        let trigger = bounds("Suggest completions (Ctrl+Space)");
        assert!(trigger.x >= eval.x + eval.width - 1. && trigger.x + trigger.width <= 390.);
        let mut rows = completions(92);
        rows[2].label = "超长名称".repeat(120);
        set(ui.suggestions, rows);
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let overlay = bounds("Debug Console completions");
        let top = bounds("Insert Debugger suggestion 9, amount");
        let last = bounds("Insert History suggestion 13, amount");
        assert!(
            overlay.x >= 0. && overlay.x + overlay.width <= 391. && overlay.y >= list.y - 1.,
            "{list:?} {overlay:?}"
        );
        assert!(
            top.height >= 16.
                && last.y >= top.y + 4. * top.height - 2.
                && last.y + last.height <= eval.y + 1.,
            "{top:?} {last:?} {eval:?}"
        );
        let after = bounds("Debug Console output");
        assert!((after.height - list.height).abs() < 1. && (after.y - list.y).abs() < 1.);
        assert!((bounds("Evaluate").y - eval.y).abs() < 1.);
        set(ui.suggestions, vec![]);
        set(ui.filter_open, true);
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let filter = bounds("Output filter");
        let history = bounds("Clear output filter history");
        let narrowed = bounds("Debug Console output");
        assert!(
            filter.width > 80. && filter.y > find.y && history.x + history.width <= 391.,
            "{filter:?} {history:?}"
        );
        assert!(narrowed.y >= filter.y + filter.height - 1. && narrowed.height > 50.);
        for name in [
            "Toggle output filter",
            "Fuzzy match, off",
            "Search source file names, off",
            "Show matching lines only, off",
            "Clear Debug Console",
        ] {
            let rect = bounds(name);
            assert!(
                rect.width > 12. && rect.x + rect.width <= 391.,
                "{name} {rect:?}"
            );
        }
        set(ui.suggestions, completions(93));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let end = bounds("Insert History suggestion 13, amount");
        assert!(end.height > 15. && end.y + end.height <= eval.y + 1.);
        assert!((bounds("Evaluate").y - eval.y).abs() < 1.);
    }
}
