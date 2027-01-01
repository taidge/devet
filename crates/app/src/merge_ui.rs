//! Glory merge editor. Only the active hunk and one page of the result are
//! mounted. The underlying merge and editor transactions retain the full text.
use super::*;
use crate::git::merge::{Choice, Merge};
use crate::git::merge_sources::{Automatic, Source};
use devet_editor::merge_buffer::{Cursor, ResultBuffer};
use devet_storage::MergeLayout;
use std::ops::Range;
#[path = "merge_block_ui.rs"]
mod blocks;
#[cfg(test)]
#[path = "merge_layout_tests.rs"]
mod layout_tests;
#[path = "merge_result_ui.rs"]
pub(super) mod result;
#[path = "merge_screen.rs"]
mod screen;
#[path = "merge_scroll.rs"]
mod scrolling;

pub const MERGE_PAGE: usize = 100;

/// A screen line in the mounted page. Spans are UTF-8 byte offsets within
/// the original line. A spacer never owns a document position.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Slot {
    row: Option<usize>,
    spans: Vec<Range<usize>>,
    badge: Option<blocks::Badge>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Row {
    number: usize,
    text: String,
    mark: &'static str,
    spans: Vec<Range<usize>>,
}

impl Row {
    fn new(number: usize, line: &str, mark: &'static str) -> Self {
        let text = if line.len() > 4096 {
            format!("{}…", &line[..line.floor_char_boundary(4096)])
        } else {
            line.to_owned()
        };
        Self {
            number,
            text,
            mark,
            spans: Vec::new(),
        }
    }
}

// Snapshot coordinates include lone CR endings. Walk from either end so
// obtaining context before a hunk never copies the whole file.
struct SourceLines<'a>(&'a str);

impl<'a> Iterator for SourceLines<'a> {
    type Item = &'a str;
    fn next(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let Some(end) = self.0.find(['\r', '\n']) else {
            return Some(std::mem::take(&mut self.0));
        };
        let line = &self.0[..end];
        let n = if self.0[end..].starts_with("\r\n") {
            2
        } else {
            1
        };
        self.0 = &self.0[end + n..];
        Some(line)
    }
}

impl DoubleEndedIterator for SourceLines<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.0.is_empty() {
            return None;
        }
        let body = self
            .0
            .strip_suffix("\r\n")
            .or_else(|| self.0.strip_suffix(['\r', '\n']))
            .unwrap_or(self.0);
        let start = body.rfind(['\r', '\n']).map_or(0, |i| i + 1);
        self.0 = &body[..start];
        Some(&body[start..])
    }
}

fn context_style(side: usize, line: usize, automatic: &[Automatic]) -> &'static str {
    for change in automatic {
        let range = if side == 1 {
            &change.base
        } else if side == change.side {
            &change.range
        } else {
            continue;
        };
        if range.contains(&line) {
            return if side == 1 {
                "merge-auto-base"
            } else {
                "merge-auto"
            };
        }
        // A deletion has no destination line. Mark the seam above the
        // following line without painting that unchanged line as modified.
        if range.is_empty() && range.start == line {
            return "merge-auto-seam";
        }
    }
    "context"
}

#[cfg(test)]
fn source_rows(source: &Source<'_>, side: usize, page: usize, automatic: &[Automatic]) -> Vec<Row> {
    window(source, side, page, automatic, [4, 4])
}

fn window(
    source: &Source<'_>,
    side: usize,
    page: usize,
    automatic: &[Automatic],
    context: [usize; 2],
) -> Vec<Row> {
    let mut rows = Vec::new();
    let first = source.line.filter(|&line| line > 0);
    if first.is_none() {
        rows.push(Row::new(0, "Line unavailable", "merge-unmapped"));
    }
    if page == 0
        && let Some(line) = first
    {
        rows.extend(
            SourceLines(source.before)
                .rev()
                .take(context[0].min(line - 1))
                .enumerate()
                .map(|(i, text)| {
                    let number = line - i - 1;
                    Row::new(number, text, context_style(side, number, automatic))
                }),
        );
        rows.reverse();
    }
    let skip = page * MERGE_PAGE;
    let mut lines = SourceLines(source.body).skip(skip).peekable();
    if lines.peek().is_none() {
        let label = match (source.body.is_empty(), first) {
            (true, Some(line)) => format!("Empty at line {line}"),
            (true, None) => "Empty".into(),
            _ => "End of change".into(),
        };
        rows.push(Row::new(0, &label, "merge-empty"));
        if page != 0 {
            return rows;
        }
    }
    let mut next = first.map_or(0, |line| line + skip);
    for text in lines.by_ref().take(MERGE_PAGE) {
        rows.push(Row::new(next, text, ""));
        if first.is_some() {
            next += 1;
        }
    }
    if first.is_some() && lines.next().is_none() {
        rows.extend(
            SourceLines(source.after)
                .take(context[1])
                .enumerate()
                .map(|(i, text)| {
                    let number = next + i;
                    Row::new(number, text, context_style(side, number, automatic))
                }),
        );
    }
    rows
}

#[derive(Clone, Copy)]
struct Column {
    caption: Cage<String>,
    rows: Cage<Vec<Row>>,
    selected: Cage<bool>,
    node: Node,
}

impl Column {
    fn new(s: &Scope) -> Self {
        Self {
            caption: s.cage(String::new()),
            rows: s.cage(vec![]),
            selected: s.cage(false),
            node: s.cage(None),
        }
    }
    fn body(
        self,
        side: usize,
        focused: Cage<Option<usize>>,
        on_scroll: impl Fn(Event) + 'static,
    ) -> impl Widget {
        view()
            .class("merge-code")
            .on(glory::render::EventKind::Scroll, on_scroll)
            .name(["Current source", "Base source", "Incoming source"][side])
            .focus(glory::render::FocusMode::Programmatic)
            .on(focus_changed, move |event| {
                if let Event::FocusChanged(on) = event {
                    if on && side != 1 {
                        set(focused, Some(side));
                    } else if focused.get_untracked() == Some(side) {
                        set(focused, None);
                    }
                }
            })
            .node_ref(self.node)
            // Repeated unnumbered lines are valid when the hunk is ambiguous.
            .fill(
                each(
                    self.rows
                        .map(|rows| rows.iter().cloned().enumerate().collect::<Vec<_>>()),
                )
                .key(Clone::clone)
                .seed(|(_, row)| result::source_row(row)),
            )
    }
}

#[derive(Clone, Copy)]
pub struct MergeUi {
    pub epoch: Cage<u64>,
    pub path: Cage<String>,
    pub progress: Cage<String>,
    pub ready: Cage<bool>,
    pub checking: Cage<bool>,
    pub can_undo: Cage<bool>,
    pub can_redo: Cage<bool>,
    pub apply_node: Node,
    pub result_node: Node,
    pub ime: Node,
    pub source_nodes: [Node; 3],
    root: Node,
    focused: Cage<Option<usize>>,
    automatic: Cage<usize>,
    source_page: Cage<String>,
    pub source_pages: Cage<usize>,
    result_page: Cage<String>,
    has_base: Cage<bool>,
    can_smart: Cage<bool>,
    can_compare: Cage<bool>,
    layout: Cage<MergeLayout>,
    resolved: Cage<bool>,
    resolution: Cage<String>,
    inputs: [Column; 3],
    result: result::ResultPane,
    sync: scrolling::Sync,
    block: Cage<blocks::Block>,
    neighbours: Cage<Vec<blocks::Block>>,
}

impl MergeUi {
    pub fn new(s: &Scope) -> Self {
        let inputs = std::array::from_fn(|_| Column::new(s));
        Self {
            epoch: s.cage(0),
            path: s.cage(String::new()),
            progress: s.cage(String::new()),
            ready: s.cage(false),
            checking: s.cage(false),
            can_undo: s.cage(false),
            can_redo: s.cage(false),
            apply_node: s.cage(None),
            result_node: s.cage(None),
            ime: s.cage(None),
            source_nodes: inputs.map(|x| x.node),
            root: s.cage(None),
            focused: s.cage(None),
            automatic: s.cage(0),
            source_page: s.cage(String::new()),
            source_pages: s.cage(1),
            result_page: s.cage(String::new()),
            has_base: s.cage(false),
            can_smart: s.cage(false),
            can_compare: s.cage(false),
            layout: s.cage(MergeLayout::default()),
            resolved: s.cage(false),
            resolution: s.cage(String::new()),
            inputs,
            result: result::ResultPane::new(s),
            sync: scrolling::Sync::new(s),
            block: s.cage(blocks::Block::default()),
            neighbours: s.cage(vec![]),
        }
    }
    pub fn clear(self, epoch: u64) {
        self.sync.clear();
        set(self.block, blocks::Block::default());
        set(self.neighbours, vec![]);
        set(self.epoch, epoch);
        set(self.focused, None);
        set(self.automatic, 0);
        for flag in [
            self.ready,
            self.checking,
            self.can_undo,
            self.can_redo,
            self.has_base,
            self.can_smart,
            self.can_compare,
            self.resolved,
        ] {
            set(flag, false);
        }
        for field in [
            self.path,
            self.source_page,
            self.result_page,
            self.resolution,
        ] {
            set(field, String::new());
        }
        set(self.progress, "Reading conflicts…".into());
        self.result.clear();
        for column in self.inputs {
            set(column.rows, vec![]);
            set(column.caption, String::new());
            set(column.selected, false);
        }
    }
    pub fn layout(self, layout: MergeLayout) {
        set(self.layout, layout);
    }
    pub fn input_side(self) -> Option<usize> {
        self.focused.get_untracked()
    }
    pub fn focus_input(self, scope: &Scope, side: Option<usize>) {
        let side = side.filter(|&i| i == 0 || i == 2);
        let previous = self.focused.get_untracked();
        set(self.focused, side);
        let target = match side {
            Some(i) => self.source_nodes[i],
            None if previous.is_none() => return,
            None if self.result.editing.get_untracked() => self.ime,
            None => self.root,
        };
        if let Some(node) = target.get_untracked() {
            let _ = scope.action(glory::render::Action::Focus(node));
        }
    }

    /// File-wide snapshot comparison does not depend on showing the Base
    /// pane or on whether this particular conflict can be combined safely.
    pub fn availability(self, smart: bool, compare: bool) {
        set(self.can_smart, smart);
        set(self.can_compare, compare);
    }

    // Keep all four panes mounted. Moving the result by reparenting it
    // would drop native focus, scroll offsets and the IME candidate anchor.
    fn pane_class(self) -> String {
        let layout = self.layout.get();
        match (
            layout.columns,
            layout.show_base && self.has_base.get(),
            layout.base_center,
        ) {
            (true, true, _) => "merge-panes columns base-top",
            (true, false, _) => "merge-panes columns",
            (false, true, true) => "merge-panes mixed base-center",
            (false, true, false) => "merge-panes mixed base-top",
            (false, false, _) => "merge-panes mixed",
        }
        .to_owned()
    }
    fn sources(
        self,
        file: &Merge,
        index: usize,
        choice: Option<Choice>,
        page: &mut usize,
        context: [usize; 2],
    ) -> [Vec<Row>; 3] {
        let c = &file.conflicts[index];
        let data = [0, 1, 2].map(|side| file.sources.view(file, index, side));
        let layout = self.layout.get_untracked();
        let show_base = layout.show_base && c.base.is_some();
        set(self.automatic, file.sources.automatic.len());
        let automatic = if layout.show_automatic {
            file.sources.automatic.as_slice()
        } else {
            &[]
        };
        let pages = data
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 1 || show_base)
            .map(|(_, source)| SourceLines(source.body).count().div_ceil(MERGE_PAGE))
            .max()
            .unwrap_or(1)
            .max(1);
        *page = (*page).min(pages - 1);
        set(self.source_pages, pages);
        set(self.has_base, c.base.is_some());
        set(
            self.source_page,
            if pages == 1 {
                String::new()
            } else {
                format!("{} / {pages}", *page + 1)
            },
        );
        for (i, (name, label)) in [
            ("Current", c.current_label.as_str()),
            ("Base", ""),
            ("Incoming", c.incoming_label.as_str()),
        ]
        .into_iter()
        .enumerate()
        {
            let column = self.inputs[i];
            set(
                column.caption,
                if label.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name}   ·   {label}")
                },
            );
        }
        self.show_choice(choice);
        std::array::from_fn(|i| {
            if i == 1 && c.base.is_none() {
                vec![]
            } else {
                window(&data[i], i, *page, automatic, context)
            }
        })
    }

    fn show_choice(self, choice: Option<Choice>) {
        let both = matches!(
            choice,
            Some(Choice::Both | Choice::IncomingFirst | Choice::Smart | Choice::SmartIncomingFirst)
        );
        for (column, side) in
            self.inputs
                .into_iter()
                .zip([Choice::Current, Choice::Base, Choice::Incoming])
        {
            set(
                column.selected,
                choice == Some(side) || (both && side != Choice::Base),
            );
        }
        set(
            self.resolution,
            match choice {
                None => "Unresolved",
                Some(Choice::Current) => "Current",
                Some(Choice::Base) => "Base",
                Some(Choice::Incoming) => "Incoming",
                Some(Choice::Both) => "Current + incoming",
                Some(Choice::IncomingFirst) => "Incoming + current",
                Some(Choice::Smart) => "Smart · Current first",
                Some(Choice::SmartIncomingFirst) => "Smart · Incoming first",
            }
            .to_owned(),
        );
    }
    pub fn shift(self, held: bool) {
        set(self.result.shift, held);
    }
    pub fn preview(
        self,
        data: &ResultBuffer,
        mark: Range<usize>,
        page: &mut usize,
        cursor: Option<Cursor>,
        manual: bool,
        resolved: bool,
    ) {
        set(self.resolved, resolved);
        if manual || !resolved {
            for column in self.inputs {
                set(column.selected, false);
            }
        }
        if manual {
            set(
                self.resolution,
                if resolved {
                    "Manual"
                } else {
                    "Manual · unresolved"
                }
                .into(),
            );
        } else if !resolved {
            set(self.resolution, "Unresolved".into());
        } else if self.resolution.get_untracked() == "Unresolved" {
            set(self.resolution, "Resolved".into());
        }
        let style = if !resolved {
            "unresolved"
        } else if manual {
            "manual"
        } else {
            "accepted"
        };
        let pages = self
            .result
            .load(self.epoch.get_untracked(), data, mark, page, cursor, style);
        set(
            self.result_page,
            if pages == 1 {
                String::new()
            } else {
                format!("{} / {pages}", *page + 1)
            },
        );
    }
    fn button(
        self,
        bus: &(impl Fn(Action) + Clone + 'static),
        label: &'static str,
        cmd: &'static str,
    ) -> sapid::Button {
        let bus = bus.clone();
        sapid::button()
            .unstyled()
            .class("merge-btn")
            .label(label)
            .on_press(move || bus(Action::Merge(self.epoch.get_untracked(), cmd)))
    }
    fn page(self, bus: impl Fn(Action) + Clone + 'static, source: bool) -> impl Widget {
        let (label, prev, next) = if source {
            (self.source_page, "mergeSourcePrev", "mergeSourceNext")
        } else {
            (self.result_page, "mergePagePrev", "mergePageNext")
        };
        view()
            .class(label.map(|s| {
                if s.is_empty() {
                    "hidden"
                } else {
                    "merge-pager"
                }
                .to_owned()
            }))
            .fill((
                self.button(&bus, "‹", prev),
                text().content(label),
                self.button(&bus, "›", next),
            ))
    }
    fn input(self, bus: impl Fn(Action) + Clone + 'static, index: usize) -> impl Widget {
        let column = self.inputs[index];
        let class = ["ours", "base", "theirs"][index];
        let cmd = ["mergeCurrent", "mergeRestoreBase", "mergeIncoming"][index];
        let open = ["mergeOpenCurrent", "mergeOpenBase", "mergeOpenIncoming"][index];
        let mut header = view().class("merge-cap").fill(
            self.button(&bus, "", open)
                .name(
                    [
                        "Open Current preview",
                        "Open Base preview",
                        "Open Incoming preview",
                    ][index],
                )
                .class("merge-caption")
                .enabled(
                    self.checking
                        .map(move |checking| !*checking && (index != 1 || self.can_compare.get())),
                )
                .fill((
                    text().class("merge-source-title").content(column.caption),
                    text().class("merge-arrow").content("↗"),
                )),
        );
        if index != 1 {
            let (name, compare) = if index == 0 {
                ("Compare Current with Base", "mergeCompareCurrent")
            } else {
                ("Compare Incoming with Base", "mergeCompareIncoming")
            };
            header = header.fill(
                self.button(&bus, "vs Base", compare)
                    .name(name)
                    .class("merge-btn merge-compare")
                    .enabled(self.can_compare.map(move |ok| *ok && !self.checking.get()))
                    .label(
                        self.can_compare
                            .map(|ok| if *ok { "vs Base" } else { "No Base" }.to_owned()),
                    ),
            );
        }
        view()
            .class(self.focused.map(move |focused| {
                if *focused == Some(index) {
                    format!("merge-input {class} source-focused")
                } else {
                    format!("merge-input {class}")
                }
            }))
            .fill((
                header.fill(self.block_button(bus.clone(), cmd, move |button| {
                    button
                        .name(["Accept Current", "Accept Base", "Accept Incoming"][index])
                        .class(column.selected.map(|yes| {
                            if *yes {
                                "merge-btn chosen"
                            } else {
                                "merge-btn"
                            }
                            .to_string()
                        }))
                        .label(
                            column
                                .selected
                                .map(|yes| if *yes { "Accepted" } else { "Accept" }.to_string()),
                        )
                })),
                column.body(index, self.focused, self.on_scroll(index)),
            ))
    }
    pub fn view(self, bus: &Bus) -> impl Widget {
        let bus = bus.clone();
        self.panel(move |action| bus.send(action))
    }

    fn panel(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let bus = &send;
        view()
            .class("merge-view")
            .focus(glory::render::FocusMode::Programmatic)
            .node_ref(self.root)
            .fill((
                view().class("merge-head").fill((
                    text().class("merge-heading").content("Merge"),
                    self.button(bus, "…", "mergeActions")
                        .class("merge-btn merge-actions")
                        .name("Merge actions"),
                    text().class("merge-path").content(self.path),
                    self.button(bus, "‹", "mergePrev")
                        .name("Previous Conflict (Alt+PageUp)"),
                    text().class("merge-progress").content(self.progress),
                    self.button(bus, "›", "mergeNext")
                        .name("Next Conflict (Alt+PageDown)"),
                    self.button(bus, "Undo", "mergeUndo").enabled(self.can_undo),
                    self.button(bus, "Redo", "mergeRedo").enabled(self.can_redo),
                    self.button(bus, "Apply to Editor", "mergeApply")
                        .enabled(self.ready)
                        .class(self.ready.map(|ready| {
                            if *ready {
                                "merge-btn merge-apply"
                            } else {
                                "merge-btn unavailable"
                            }
                            .to_owned()
                        }))
                        .label(self.checking.map(|busy| {
                            if *busy {
                                "Checking…"
                            } else {
                                "Apply to Editor"
                            }
                            .to_string()
                        }))
                        .node_ref(self.apply_node),
                    self.button(bus, "×", "mergeClose")
                        .name("Close Merge Editor (Esc)")
                        .class("merge-btn close-merge"),
                )),
                view().class("merge-options").fill((
                    self.button(bus, "Columns", "mergeToggleLayout")
                        .name("Toggle merge layout")
                        .label(self.layout.map(|layout| {
                            if layout.columns { "Mixed" } else { "Columns" }.to_owned()
                        })),
                    self.button(bus, "Show Base", "mergeToggleBase")
                        .name("Toggle Base pane")
                        .enabled(self.has_base)
                        .label(self.layout.map(move |layout| {
                            if layout.show_base && self.has_base.get() {
                                "Hide Base"
                            } else {
                                "Show Base"
                            }
                            .to_owned()
                        })),
                    self.block_button(send.clone(), "mergeSmart", move |button| {
                        button
                            .name("Smart merge")
                            .class("merge-btn merge-smart")
                            .label(self.can_smart.map(move |ok| {
                                if *ok {
                                    "Smart"
                                } else if !self.has_base.get() {
                                    "Smart needs Base"
                                } else {
                                    "Smart unavailable"
                                }
                                .to_owned()
                            }))
                    }),
                    view().class("merge-auto-tools").fill((
                        self.button(bus, "Show auto", "mergeToggleAutomatic")
                            .name("Toggle automatic changes")
                            .pressed(self.layout.map(|layout| layout.show_automatic))
                            .class(self.layout.map(|layout| {
                                if layout.show_automatic {
                                    "merge-btn merge-auto-on"
                                } else {
                                    "merge-btn"
                                }
                                .to_owned()
                            }))
                            .label(self.layout.map(|layout| {
                                if layout.show_automatic {
                                    "Hide auto"
                                } else {
                                    "Show auto"
                                }
                                .to_owned()
                            })),
                        self.button(bus, "List", "mergeListAutomatic")
                            .name("List automatic changes")
                            .enabled(self.automatic.map(move |n| *n > 0 && !self.checking.get()))
                            .label(self.automatic.map(|n| format!("List ({n})"))),
                    )),
                    self.block_button(send.clone(), "mergeBoth", |b| b.label("Current + Incoming")),
                    self.block_button(send.clone(), "mergeReverse", |b| {
                        b.label("Incoming + Current")
                    }),
                    self.block_button(send.clone(), "mergeReset", |b| b.label("Reset")),
                    view().class("spacer"),
                    view().class("merge-skip").fill((
                        self.button(bus, "‹", "mergePrevUnresolved")
                            .name("Previous unresolved conflict"),
                        self.button(bus, "Unresolved", "mergeListUnresolved")
                            .class("merge-btn merge-pending-list")
                            .name("List unresolved conflicts"),
                        self.button(bus, "›", "mergeNextUnresolved")
                            .name("Next unresolved conflict"),
                    )),
                    self.page(send.clone(), true),
                )),
                self.block_strip(send.clone()),
                view().class_fn(move || self.pane_class()).fill((
                    self.input(send.clone(), 0),
                    self.input(send.clone(), 1),
                    self.input(send.clone(), 2),
                    view()
                        .class(self.result.editing.map(|on| {
                            if *on {
                                "merge-output editing"
                            } else {
                                "merge-output"
                            }
                            .to_owned()
                        }))
                        .fill((
                            self.result.body(
                                self.result_node,
                                self.ime,
                                send.clone(),
                                self.on_scroll(3),
                            ),
                            view().class("merge-cap").fill((
                                self.button(bus, "Result ↗", "mergeOpenResult")
                                    .class("merge-heading merge-result-open")
                                    .name("Open Result preview")
                                    .enabled(self.checking.map(|checking| !checking)),
                                self.button(bus, "Edit", "mergeEdit")
                                    .name("Toggle merge result editing")
                                    .label(
                                        self.result
                                            .editing
                                            .map(|on| if *on { "Done" } else { "Edit" }.to_owned()),
                                    )
                                    .enabled(self.checking.map(|checking| !checking)),
                                text()
                                    .class(self.resolved.map(|resolved| {
                                        if *resolved {
                                            "merge-resolution"
                                        } else {
                                            "merge-resolution pending"
                                        }
                                        .to_owned()
                                    }))
                                    .content(self.resolution),
                                view().class("spacer"),
                                self.page(send.clone(), false),
                                text().class("merge-note").content(self.result.note),
                            )),
                        )),
                )),
            ))
    }
}
