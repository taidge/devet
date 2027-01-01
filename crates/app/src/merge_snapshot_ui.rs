//! Read-only source and result views reuse result rows without mounting an IME.
use super::merge_ui::result::ResultPane;
use super::*;
use devet_editor::merge_buffer::ResultBuffer;
use std::ops::Range;

#[derive(Clone, Copy)]
pub struct SnapshotUi {
    pub input: Node,
    pub code: Node,
    pub query: Cage<String>,
    pub exact: Cage<bool>,
    pub jumping: Cage<bool>,
    pub title: Cage<String>,
    pub standalone: Cage<bool>,
    pub count: Cage<String>,
    pub has_base: Cage<bool>,
    pub side: Cage<usize>,
    pub position: Cage<String>,
    paging: Cage<(bool, bool)>,
    pub epoch: Cage<u64>,
    pub automatic: Cage<bool>,
    pane: ResultPane,
}

impl SnapshotUi {
    pub fn new(s: &Scope) -> Self {
        Self {
            input: s.cage(None),
            code: s.cage(None),
            query: s.cage(String::new()),
            exact: s.cage(false),
            jumping: s.cage(false),
            title: s.cage(String::new()),
            standalone: s.cage(false),
            count: s.cage(String::new()),
            has_base: s.cage(false),
            side: s.cage(0),
            position: s.cage(String::new()),
            epoch: s.cage(0),
            automatic: s.cage(false),
            paging: s.cage((false, false)),
            pane: ResultPane::new(s),
        }
    }
    pub fn shift(self, held: bool) {
        set(self.pane.shift, held);
    }
    pub fn clear(self) {
        self.pane.clear();
        set(self.epoch, 0);
        set(self.standalone, false);
        set(self.has_base, false);
        set(self.side, 0);
        set(self.paging, (false, false));
        set(self.query, String::new());
        set(self.title, String::new());
        set(self.count, String::new());
        set(self.position, String::new());
        set(self.exact, false);
        set(self.jumping, false);
        set(self.automatic, false);
    }
    pub fn draw(self, scope: &Scope, epoch: u64, data: &ResultBuffer, mark: Range<usize>) {
        set(self.epoch, epoch);
        let cursor = data.cursor();
        let mut page = 0;
        let pages = self
            .pane
            .load(epoch, data, mark, &mut page, Some(cursor), "snapshot-mark");
        set(self.paging, (page > 0, page + 1 < pages));
        let line = data.line(cursor.head);
        let col = data.text()[data.line_start(line)..cursor.head]
            .encode_utf16()
            .count()
            + 1;
        let mut position = format!("Ln {line}, Col {col}");
        if pages > 1 {
            position.push_str(&format!("   ·   {} / {pages}", page + 1));
        }
        set(self.position, position);
        self.pane.reveal(scope, self.epoch, self.code, |_| {});
    }
    pub fn view(self, bus: &Bus) -> impl Widget {
        let button = |title: &'static str, label: &'static str, cmd: &'static str| {
            let bus = bus.clone();
            sapid::button()
                .unstyled()
                .name(title)
                .label(label)
                .class("merge-btn")
                .on_press(move || bus.send(Action::Merge(self.epoch.get_untracked(), cmd)))
        };
        let tab = |index: usize, label: &'static str, cmd: &'static str| {
            button(label, label, cmd).class(self.side.map(move |side| {
                if index == *side {
                    "merge-btn snapshot-active"
                } else {
                    "merge-btn"
                }
                .to_owned()
            }))
        };
        let versions = || {
            view().class(self.standalone.map(|standalone| {
                if *standalone {
                    "hidden"
                } else {
                    "snapshot-versions"
                }
                .to_owned()
            }))
        };
        view().class("merge-snapshot").fill((
            view().class("merge-head").fill((
                button("Return (Esc)", "‹ Back", "mergeReturn")
                    .name(self.standalone.map(|standalone| {
                        if *standalone {
                            "Return from read-only preview (Esc)"
                        } else {
                            "Return to Merge Editor (Esc)"
                        }
                        .to_owned()
                    }))
                    .label(self.standalone.map(|standalone| {
                        if *standalone { "‹ Back" } else { "‹ Merge" }.to_owned()
                    })),
                versions().fill((
                    tab(0, "Current", "mergeOpenCurrent"),
                    tab(1, "Base", "mergeOpenBase").enabled(self.has_base),
                    tab(2, "Incoming", "mergeOpenIncoming"),
                    tab(3, "Result", "mergeOpenResult"),
                )),
                text().class("merge-path").content(self.title),
                text().class("merge-note").content("Read-only"),
            )),
            view().class("merge-options").fill((
                button("Find or go to line", "Find", "snapshotMode").label(
                    self.jumping
                        .map(|on| if *on { "Line" } else { "Find" }.to_owned()),
                ),
                field(
                    self.input,
                    self.query,
                    "Find or :line",
                    bus,
                    Focus::SnapshotFind,
                ),
                button("Match Case", "Aa", "snapshotCase").class(self.exact.map(|exact| {
                    if *exact {
                        "merge-btn snapshot-active"
                    } else {
                        "merge-btn"
                    }
                    .to_owned()
                })),
                text().class("merge-note").content(self.count),
                button("Previous match (Shift+F3)", "↑", "previousMatch"),
                button("Next match (F3) or go to line", "↓", "match"),
                view().class("spacer"),
                view()
                    .class(self.paging.map(|&(prev, next)| {
                        if prev || next {
                            "merge-pager"
                        } else {
                            "hidden"
                        }
                        .to_owned()
                    }))
                    .fill((
                        button("Previous page", "‹", "snapshotPrevPage")
                            .enabled(self.paging.map(|p| p.0)),
                        text().class("merge-location").content(self.position),
                        button("Next page", "›", "snapshotNextPage")
                            .enabled(self.paging.map(|p| p.1)),
                    )),
                text()
                    .class(self.paging.map(|&(prev, next)| {
                        if prev || next {
                            "hidden"
                        } else {
                            "merge-location"
                        }
                        .to_owned()
                    }))
                    .content(self.position),
                versions().fill((
                    button("Previous change (Alt+PageUp)", "‹", "mergePrev"),
                    text().class("merge-note").content(
                        self.automatic
                            .map(|auto| if *auto { "Auto" } else { "Conflict" }.to_owned()),
                    ),
                    button("Next change (Alt+PageDown)", "›", "mergeNext"),
                )),
            )),
            self.pane.snapshot(self.code, bus),
        ))
    }
}
