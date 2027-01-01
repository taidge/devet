//! A read-only view is a temporary projection. Each view owns its cursor,
//! selection and search state, never the draft's undo stack or disk path.
use super::*;
use devet_editor::merge_preview::Preview;
use std::ops::Range;

const LABELS: [&str; 4] = ["Current", "Base", "Incoming", "Result"];

pub(super) fn side(cmd: &str) -> Option<usize> {
    match cmd {
        "mergeOpenCurrent" => Some(0),
        "mergeOpenBase" => Some(1),
        "mergeOpenIncoming" => Some(2),
        "mergeOpenResult" => Some(3),
        _ => None,
    }
}

pub(super) struct DocumentView {
    pub(super) preview: Preview,
    origin: Origin,
    mark: Option<Range<usize>>,
}

#[derive(Clone, Copy)]
enum Origin {
    Merge {
        side: usize,
        automatic: bool,
        index: usize,
    },
    History,
    Terminal,
    Test {
        run: u64,
    },
    Script {
        execution: bool,
    },
}

impl Draft {
    pub(super) fn automatic_rows(&self, epoch: u64, query: &str, limit: usize) -> Vec<Item> {
        let mut rows: Vec<_> = self
            .file
            .sources
            .automatic
            .iter()
            .enumerate()
            .filter_map(|(index, c)| {
                let kind = if c.range.is_empty() {
                    "Deletion"
                } else if c.base.is_empty() {
                    "Insertion"
                } else {
                    "Change"
                };
                let label = format!("{} · {kind} at line {}", LABELS[c.side], c.range.start);
                let detail = format!(
                    "Base {}   −{}   +{}",
                    c.base.start,
                    c.base.len(),
                    c.range.len()
                );
                (query.is_empty()
                    || label.to_lowercase().contains(query)
                    || detail.to_lowercase().contains(query))
                .then_some(Item {
                    label,
                    detail,
                    icon: "git".into(),
                    active: false,
                    depth: 0,
                    action: Action::MergeAutomatic(epoch, index),
                })
            })
            .take(limit + 1)
            .collect();
        if rows.len() > limit {
            rows[limit] = Item {
                label: "Show more changes".into(),
                detail: format!("{limit} shown"),
                icon: "down".into(),
                active: false,
                depth: 0,
                action: Action::MergeMore(epoch, limit),
            };
        }
        rows
    }

    // The gap must still contain exactly the original text. Offset edits
    // inside earlier conflicts are fine; guessing after a manual rewrite isn't.
    fn automatic_result(&self, lines: &Range<usize>) -> Option<Range<usize>> {
        let mut original = 0;
        let mut first = 1;
        let mut result = 0;
        let mut end = self.file.original.len();
        let mut result_end = self.buffer.text().len();
        for (c, s) in self.file.conflicts.iter().zip(&self.spans.0) {
            if lines.end <= c.line {
                end = c.range.start;
                result_end = s.range.start;
                break;
            }
            original = c.range.end;
            result = s.range.end;
            first = c.line + self.file.original[c.range.clone()].lines().count();
        }
        let gap = self.file.original.get(original..end)?;
        if lines.start < first || self.buffer.text().get(result..result_end)? != gap {
            return None;
        }
        let row = self.buffer.line(result) + lines.start - first;
        Some(row..row + lines.len())
    }

    fn document(&self, side: usize, index: usize, automatic: bool) -> Result<DocumentView, String> {
        let text = match side {
            0 => &self.file.current_text,
            1 => self
                .file
                .base_text
                .as_ref()
                .ok_or("No common ancestor for this file")?,
            2 => &self.file.incoming_text,
            3 => self.buffer.text(),
            _ => return Err("Unknown merge version".into()),
        };
        let mark = if automatic {
            let c = self
                .file
                .sources
                .automatic
                .get(index)
                .ok_or("This change is no longer available")?;
            match side {
                1 => Some(c.base.clone()),
                3 => c
                    .original
                    .as_ref()
                    .and_then(|lines| self.automatic_result(lines)),
                _ if side == c.side => Some(c.range.clone()),
                _ => Some(c.other.clone()),
            }
        } else if side == 3 {
            let range = &self.spans.0[index].range;
            let start = self.buffer.line(range.start);
            Some(start..start + self.buffer.text()[range.clone()].lines().count())
        } else {
            let src = self.file.sources.view(&self.file, index, side);
            src.line
                .map(|first| first..first + src.body.lines().count())
        };
        let mut line = mark.as_ref().map_or(1, |r| r.start);
        if !automatic && index == self.active && self.editing {
            if side == 3 {
                line = self.buffer.line(self.buffer.cursor().head);
            } else if matches!(side, 0 | 2)
                && let Some(r) = &mark
            {
                line += self
                    .input_offset(index, side == 2)
                    .min(r.len().saturating_sub(1));
            }
        }
        Ok(DocumentView {
            preview: Preview::new(text.to_owned(), line),
            origin: Origin::Merge {
                side,
                automatic,
                index,
            },
            mark,
        })
    }
}

impl App {
    pub(in crate::app) fn snapshot_open(&self) -> bool {
        self.merge.snapshot.is_some()
    }
    pub(in crate::app) fn history_snapshot_open(&self) -> bool {
        matches!(
            self.merge.snapshot.as_ref().map(|doc| doc.origin),
            Some(Origin::History)
        )
    }

    pub(in crate::app) fn standalone_snapshot_open(&self) -> bool {
        self.history_snapshot_open()
            || self.script_snapshot_open()
            || self.test_snapshot_run().is_some()
            || matches!(
                self.merge.snapshot.as_ref().map(|doc| doc.origin),
                Some(Origin::Terminal)
            )
    }

    pub(in crate::app) fn script_snapshot_open(&self) -> bool {
        matches!(
            self.merge.snapshot.as_ref().map(|doc| doc.origin),
            Some(Origin::Script { .. })
        )
    }

    pub(in crate::app) fn script_execution_open(&self) -> bool {
        matches!(
            self.merge.snapshot.as_ref().map(|doc| doc.origin),
            Some(Origin::Script { execution: true })
        )
    }

    #[cfg(test)]
    pub(in crate::app) fn script_preview(&self) -> Option<&Preview> {
        self.merge
            .snapshot
            .as_ref()
            .filter(|_| self.script_snapshot_open())
            .map(|doc| &doc.preview)
    }

    pub(in crate::app) fn open_script_snapshot(
        &mut self,
        title: String,
        text: String,
        location: Option<(usize, usize)>,
        execution: bool,
    ) {
        let mut preview = Preview::new(text, 1);
        let mark = location.and_then(|(line, column)| {
            preview.goto_position(line, column);
            (line > 0 && line <= preview.buffer().lines().len()).then(|| line..line + 1)
        });
        self.open_standalone_snapshot(
            title,
            DocumentView {
                preview,
                origin: Origin::Script { execution },
                mark,
            },
        );
    }

    pub(in crate::app) fn test_snapshot_run(&self) -> Option<u64> {
        match self.merge.snapshot.as_ref()?.origin {
            Origin::Test { run } => Some(run),
            _ => None,
        }
    }
    pub(in crate::app) fn close_test_snapshot(&mut self) {
        if self.test_snapshot_run().is_some() {
            self.close_standalone_snapshot();
        }
    }
    pub(in crate::app) fn open_test_snapshot(
        &mut self,
        run: u64,
        title: String,
        text: String,
        location: Option<(usize, usize)>,
    ) {
        let mut preview = Preview::new(text, 1);
        let mark = location.map(|(line, column)| {
            preview.goto_position(line, column);
            line..line + 1
        });
        self.close_test_peek();
        self.leave_terminal_editor();
        self.open_standalone_snapshot(
            title,
            DocumentView {
                preview,
                mark,
                origin: Origin::Test { run },
            },
        );
    }

    #[cfg(test)]
    pub(in crate::app) fn test_snapshot(&self) -> Option<&Preview> {
        self.test_snapshot_run()?;
        Some(&self.merge.snapshot.as_ref()?.preview)
    }

    pub(in crate::app) fn open_history_snapshot(&mut self, title: String, text: String) {
        self.open_standalone_snapshot(
            title,
            DocumentView {
                preview: Preview::new(text, 1),
                origin: Origin::History,
                mark: None,
            },
        );
    }

    pub(in crate::app) fn open_terminal_snapshot(&mut self, title: String, text: String) {
        self.open_standalone_snapshot(
            title,
            DocumentView {
                preview: Preview::new(text, 1),
                origin: Origin::Terminal,
                mark: None,
            },
        );
    }

    fn open_standalone_snapshot(&mut self, title: String, doc: DocumentView) {
        self.clear_local_preview();
        // Park an existing draft but leave an ordinary diff (including its
        // current file, page and scroll position) mounted behind this view.
        self.drop_merge();
        self.hide_find();
        self.hide_suggestions();
        let ui = self.ui.snapshot;
        set(ui.standalone, true);
        set(ui.title, title.replace(char::is_control, "�"));
        self.mount_snapshot(doc);
    }

    pub(in crate::app) fn close_standalone_snapshot(&mut self) {
        if !self.standalone_snapshot_open() {
            return;
        }
        self.drop_merge();
        self.layout();
        if self.diff_open() {
            self.focus(Focus::Diff);
            self.status("Read-only diff · Esc to close");
        } else {
            self.focus(Focus::Code);
            self.render(false);
            self.status(if self.tabs.current().is_some_and(Document::dirty) {
                "Modified"
            } else {
                "Ready"
            });
        }
    }

    pub(in crate::app) fn merge_input_side(&self) -> Option<usize> {
        self.ui.merge.input_side()
    }
    pub(super) fn release_input(&mut self) {
        self.ui.merge.focus_input(&self.scope, None);
    }
    pub(in crate::app) fn open_automatic(&mut self, id: u64, index: usize) -> Result<(), String> {
        if self.merge.epoch != id
            || !self.merge_visible()
            || self.ui.palette.get_untracked() != "mergeListAutomatic"
        {
            return Ok(());
        }
        let Some(c) = self
            .merge
            .draft
            .as_ref()
            .and_then(|d| d.file.sources.automatic.get(index))
        else {
            return Ok(());
        };
        let side = c.side;
        self.close_merge_menu();
        self.start_snapshot(side, Some((index, true)))
    }

    pub(super) fn start_snapshot(
        &mut self,
        side: usize,
        location: Option<(usize, bool)>,
    ) -> Result<(), String> {
        let d = self.merge.draft.as_ref().ok_or("Merge editor is closed")?;
        let (index, automatic) = location.unwrap_or((d.active, false));
        let view = d.document(side, index, automatic)?;
        let ui = self.ui.snapshot;
        let total = if automatic {
            d.file.sources.automatic.len()
        } else {
            d.file.conflicts.len()
        };
        set(
            ui.title,
            format!("{}   ·   {} / {total}", name(&d.file.path), index + 1),
        );
        set(ui.has_base, d.file.base_text.is_some());
        set(ui.standalone, false);
        set(ui.side, side);
        set(ui.automatic, automatic);
        self.mount_snapshot(view);
        Ok(())
    }

    fn mount_snapshot(&mut self, view: DocumentView) {
        let ui = self.ui.snapshot;
        set(ui.jumping, false);
        set(ui.query, String::new());
        self.merge.snapshot = Some(view);
        self.layout();
        self.focus(Focus::Diff);
        self.draw_snapshot();
    }

    fn draw_snapshot(&mut self) {
        let Some(doc) = self.merge.snapshot.as_ref() else {
            return;
        };
        let ui = self.ui.snapshot;
        let buffer = doc.preview.buffer();
        let (current, total) = doc.preview.matches();
        let query = ui.query.get_untracked();
        let count = if ui.jumping.get_untracked() || query.starts_with(':') {
            format!("1–{}", buffer.lines().len())
        } else if query.is_empty() {
            String::new()
        } else {
            format!("{current} / {total}")
        };
        set(ui.count, count);
        self.merge.epoch += 1;
        ui.draw(
            &self.scope,
            self.merge.epoch,
            buffer,
            doc.mark.clone().unwrap_or(0..0),
        );
        let Origin::Merge { side, .. } = doc.origin else {
            let kind = if self.test_snapshot_run().is_some() {
                "test result"
            } else if self.script_snapshot_open() {
                "debug source"
            } else if matches!(doc.origin, Origin::Terminal) {
                "terminal snapshot"
            } else {
                "history file"
            };
            self.status(format!(
                "Read-only {kind} · Ctrl+F find · Ctrl+G line · Ctrl+C copy · Esc to return"
            ));
            return;
        };
        let note = if doc.mark.is_none() {
            "No exact source location"
        } else if doc.mark.as_ref().is_some_and(|r| r.is_empty()) {
            "Empty change · nearest line"
        } else {
            "Read-only"
        };
        self.status(format!(
            "{} · {note} · Ctrl+F find · Ctrl+G line · Ctrl+C copy · Esc returns to merge",
            LABELS[side]
        ));
    }

    pub(in crate::app) fn snapshot_query(&mut self) -> Result<(), String> {
        if let Some(doc) = &mut self.merge.snapshot {
            let ui = self.ui.snapshot;
            let query = ui.query.get_untracked();
            doc.preview.search(
                if ui.jumping.get_untracked() || query.starts_with(':') {
                    ""
                } else {
                    &query
                },
                ui.exact.get_untracked(),
            );
            self.draw_snapshot();
        }
        Ok(())
    }

    pub(super) fn snapshot_point(&mut self, at: usize, extend: bool) -> Result<(), String> {
        if let Some(doc) = &mut self.merge.snapshot {
            doc.preview.point(at, extend);
            self.focus(Focus::Diff);
            self.draw_snapshot();
        }
        Ok(())
    }

    pub(in crate::app) fn snapshot_navigate(&mut self, key: &str, ctrl: bool, shift: bool) {
        if let Some(doc) = &mut self.merge.snapshot {
            doc.preview.navigate(key, ctrl, shift);
            self.draw_snapshot();
        }
    }

    pub(in crate::app) fn snapshot_cmd(&mut self, cmd: &str) -> Result<(), String> {
        let ui = self.ui.snapshot;
        let doc = self.merge.snapshot.as_mut().ok_or("Preview closed")?;
        if let Some(side) = side(cmd)
            && let Origin::Merge {
                index, automatic, ..
            } = doc.origin
        {
            return self.start_snapshot(side, Some((index, automatic)));
        }
        match cmd {
            "snapshotPrevPage" | "snapshotNextPage" => {
                let buf = doc.preview.buffer();
                let line = buf.line(buf.cursor().head);
                let page = (line - 1) / ui::MERGE_PAGE;
                let new_page =
                    page.saturating_add_signed(if cmd == "snapshotPrevPage" { -1 } else { 1 });
                if new_page != page && new_page * ui::MERGE_PAGE < buf.lines().len() {
                    doc.preview.goto(new_page * ui::MERGE_PAGE + 1);
                    self.focus(Focus::Diff);
                    self.draw_snapshot();
                }
            }
            "mergeClose" | "mergeReturn"
                if matches!(
                    doc.origin,
                    Origin::History
                        | Origin::Script { .. }
                        | Origin::Terminal
                        | Origin::Test { .. }
                ) =>
            {
                self.close_standalone_snapshot();
            }
            "mergeClose" | "mergeReturn" | "mergeOpen"
                if matches!(doc.origin, Origin::Merge { .. }) =>
            {
                self.merge.snapshot = None;
                ui.clear();
                self.layout();
                self.draw_merge(false)?;
                self.focus(Focus::Diff);
            }
            "mergeNext" | "mergePrev" => {
                let Origin::Merge {
                    side,
                    automatic,
                    index,
                } = doc.origin
                else {
                    return Err("Open a merge preview to navigate changes".into());
                };
                let d = self.merge.draft.as_ref().ok_or("Merge editor is closed")?;
                let n = if automatic {
                    d.file.sources.automatic.len()
                } else {
                    d.file.conflicts.len()
                };
                let index = (index + if cmd == "mergeNext" { 1 } else { n - 1 }) % n;
                self.start_snapshot(side, Some((index, automatic)))?;
            }
            "snapshotMode" => {
                return self.snapshot_cmd(if ui.jumping.get_untracked() {
                    "find"
                } else {
                    "goto"
                });
            }
            "find" | "goto" => {
                let was_jump = ui.jumping.get_untracked();
                set(ui.jumping, cmd == "goto");
                let selected = doc.preview.buffer().selected();
                if cmd == "goto" {
                    set(ui.query, String::new());
                } else if !selected.is_empty()
                    && selected.len() <= 256
                    && !selected.contains(['\r', '\n'])
                    && !selected.starts_with(':')
                {
                    set(ui.query, selected.to_owned());
                } else if was_jump || ui.query.get_untracked().starts_with(':') {
                    set(ui.query, String::new());
                }
                self.snapshot_query()?;
                self.focus(Focus::SnapshotFind);
            }
            "snapshotCase" => {
                set(ui.exact, !ui.exact.get_untracked());
                self.snapshot_query()?;
            }
            "snapshotFocus" => {
                self.focus(Focus::Diff);
            }
            "match" | "previousMatch" => {
                let query = ui.query.get_untracked();
                if let Some(number) = query
                    .strip_prefix(':')
                    .or_else(|| ui.jumping.get_untracked().then_some(query.as_str()))
                {
                    let line = number
                        .trim()
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (1..=doc.preview.buffer().lines().len()).contains(n))
                        .ok_or("Enter a valid line number")?;
                    doc.preview.goto(line);
                    set(ui.jumping, false);
                    set(ui.query, String::new());
                    self.focus(Focus::Diff);
                } else if query.is_empty() {
                    self.focus(Focus::SnapshotFind);
                    return Ok(());
                } else {
                    doc.preview.step(cmd == "match");
                }
                self.draw_snapshot();
            }
            _ if matches!(doc.origin, Origin::Test { .. }) => {
                return Err("Read-only test result · Esc to return".into());
            }
            _ if matches!(doc.origin, Origin::History) => {
                return Err("Read-only history file · Esc to return".into());
            }
            _ if matches!(doc.origin, Origin::Terminal) => {
                return Err("Read-only terminal snapshot · Esc to return".into());
            }
            _ if matches!(doc.origin, Origin::Script { .. }) => {
                return Err("Read-only debug source · Esc to return".into());
            }
            _ => return Err("Read-only preview · Return to Merge to edit the result".into()),
        }
        Ok(())
    }
}
