//! Workbench actions operate on the same versioned merge draft as the result pane.
use super::*;
use crate::git::merge_batch::{self, Batch, Plan};
use devet_editor::merge_buffer::Cursor;
use devet_storage::MergeLayout;

const LIST_PAGE: usize = 100;

fn layout_command(layout: &mut MergeLayout, cmd: &str) -> bool {
    match cmd {
        "mergeMixed" => layout.columns = false,
        "mergeColumns" => layout.columns = true,
        "mergeToggleLayout" => layout.columns = !layout.columns,
        "mergeToggleBase" => layout.show_base = !layout.show_base,
        "mergeToggleAutomatic" => layout.show_automatic = !layout.show_automatic,
        "mergeBaseTop" | "mergeBaseCenter" => {
            layout.show_base = true;
            layout.base_center = cmd == "mergeBaseCenter";
            if layout.base_center {
                layout.columns = false;
            }
        }
        _ => return false,
    }
    true
}

fn operation(cmd: &str, active: usize) -> Option<Batch> {
    Some(match cmd {
        "mergeIgnoreCurrent" | "mergeIgnoreIncoming" => {
            Batch::Ignore(active, cmd == "mergeIgnoreIncoming")
        }
        "mergeRemoveCurrent" | "mergeRemoveIncoming" => {
            Batch::Remove(active, cmd == "mergeRemoveIncoming")
        }
        "mergeRestoreBase" | "mergeBase" => Batch::RestoreBase(active),
        "mergeCurrent" => Batch::Take(active, Choice::Current),
        "mergeIncoming" => Batch::Take(active, Choice::Incoming),
        "mergeBoth" => Batch::Take(active, Choice::Both),
        "mergeReverse" => Batch::Take(active, Choice::IncomingFirst),
        "mergeAllCurrent" => Batch::AddCurrent,
        "mergeAllIncoming" => Batch::AddIncoming,
        "mergePendingCurrent" => Batch::UnresolvedCurrent,
        "mergePendingIncoming" => Batch::UnresolvedIncoming,
        "mergeToggleCurrent" => Batch::ToggleCurrent(active),
        "mergeToggleIncoming" => Batch::ToggleIncoming(active),
        "mergeSmart" | "mergeSmartIncoming" => Batch::Smart(active, cmd == "mergeSmartIncoming"),
        "mergeSmartAll" | "mergeSmartAllIncoming" => {
            Batch::SmartAll(cmd == "mergeSmartAllIncoming")
        }
        "mergeResetResult" => Batch::Reset,
        _ => return None,
    })
}

fn operation_title(op: Batch) -> &'static str {
    match op {
        Batch::Ignore(_, false) => "Ignore current change",
        Batch::Ignore(_, true) => "Ignore incoming change",
        Batch::Remove(_, false) => "Remove current change",
        Batch::Remove(_, true) => "Remove incoming change",
        Batch::RestoreBase(_) => "Restore this conflict to base",
        Batch::Take(_, Choice::Current) => "Accept current change",
        Batch::Take(_, Choice::Incoming) => "Accept incoming change",
        Batch::Take(_, Choice::Both) => "Accept current then incoming",
        Batch::Take(_, Choice::IncomingFirst) => "Accept incoming then current",
        Batch::Take(..) => "Replace this conflict",
        Batch::AddCurrent => "Accept all current changes",
        Batch::AddIncoming => "Accept all incoming changes",
        Batch::UnresolvedCurrent => "Accept current for unresolved conflicts",
        Batch::UnresolvedIncoming => "Accept incoming for unresolved conflicts",
        Batch::ToggleCurrent(_) => "Toggle current change",
        Batch::ToggleIncoming(_) => "Toggle incoming change",
        Batch::Smart(_, _) => "Smart merge this conflict",
        Batch::SmartAll(_) => "Smart merge unresolved conflicts",
        Batch::Reset => "Reset merge result",
    }
}

impl Draft {
    fn unresolved_target(&self, forward: bool) -> Option<usize> {
        let head = self.buffer.cursor().head;
        // Review outstanding sides first. Keep ignored marker blocks
        // reachable even after the last input has been acknowledged.
        let remaining = self.spans.0.iter().any(|s| !s.is_handled());
        let pending = || {
            self.spans
                .0
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.resolved && (!remaining || !s.is_handled()))
        };
        let beyond = |(i, s): (usize, &crate::git::merge_ranges::Resolution)| {
            if !self.editing {
                return if forward {
                    i > self.active
                } else {
                    i < self.active
                };
            }
            if s.range.is_empty() && s.range.start == head {
                return if forward {
                    i > self.active
                } else {
                    i < self.active
                };
            }
            if forward {
                s.range.start > head
            } else {
                s.range.end <= head
            }
        };
        let selected = if forward {
            pending()
                .find(|&item| beyond(item))
                .or_else(|| pending().next())
        } else {
            pending()
                .rev()
                .find(|&item| beyond(item))
                .or_else(|| pending().next_back())
        };
        selected.map(|(i, _)| i)
    }

    fn unresolved_rows(&self, epoch: u64, query: &str, limit: usize) -> Vec<Item> {
        let mut rows: Vec<_> = self
            .spans
            .0
            .iter()
            .enumerate()
            .filter(|(_, span)| !span.resolved)
            .filter_map(|(index, span)| {
                let line = self.buffer.line(span.range.start);
                let c = &self.file.conflicts[index];
                let label = format!("Conflict {} · Line {line}", index + 1);
                let snippet = |s: &str| {
                    s.trim_start()
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(60)
                        .collect::<String>()
                };
                let state = match span.handled {
                    [true, true] => "Markers remain · ",
                    [true, false] => "Current ignored · ",
                    [false, true] => "Incoming ignored · ",
                    _ => "",
                };
                let detail = format!("{state}{} ↔ {}", snippet(&c.current), snippet(&c.incoming));
                if !query.is_empty()
                    && ![&label, &detail, &c.current, &c.incoming]
                        .iter()
                        .any(|v| v.to_lowercase().contains(query))
                    && !self.buffer.text()[span.range.clone()]
                        .to_lowercase()
                        .contains(query)
                {
                    return None;
                }
                Some(Item {
                    label,
                    detail,
                    icon: "git".into(),
                    action: Action::MergeJump(epoch, index),
                    active: false,
                    depth: 0,
                })
            })
            .take(limit + 1)
            .collect();
        if rows.len() > limit {
            rows[limit] = Item {
                label: "Show more conflicts".into(),
                detail: format!("{limit} shown"),
                icon: "down".into(),
                action: Action::MergeMore(epoch, limit),
                active: false,
                depth: 0,
            };
        }
        rows
    }

    fn reveal_unresolved(&mut self, index: usize) {
        self.locate(index, false);
        let range = &self.spans.0[index].range;
        let text = &self.buffer.text()[range.clone()];
        let at = range.start + text.len() - text.trim_start_matches([' ', '\t']).len();
        self.buffer.set_cursor(Cursor {
            anchor: at,
            head: at,
        });
    }
}

impl App {
    pub(in crate::app) fn more_merge_conflicts(&mut self, id: u64, limit: usize) {
        if matches!(
            self.ui.palette.get_untracked().as_str(),
            "mergeListUnresolved" | "mergeListAutomatic"
        ) && self.merge.epoch == id
            && limit == self.merge.list_limit
        {
            self.merge.list_limit += LIST_PAGE;
            self.choice = limit;
            self.choices();
        }
    }
    pub(in crate::app) fn merge_menu_rows(&self, query: &str) -> Option<Vec<Item>> {
        let mode = self.ui.palette.get_untracked();
        if !matches!(
            mode.as_str(),
            "mergeActions" | "mergeListUnresolved" | "mergeListAutomatic"
        ) {
            return None;
        }
        let d = self.merge.draft.as_ref()?;
        let id = self.merge.epoch;
        if mode == "mergeListAutomatic" {
            return Some(d.automatic_rows(id, query, self.merge.list_limit));
        }
        if mode == "mergeListUnresolved" {
            return Some(d.unresolved_rows(id, query, self.merge.list_limit));
        }
        let layout = self.merge.layout;
        let base = d.file.conflicts[d.active].base.is_some();
        let pending = d.first_unresolved().is_some();
        let block = &d.spans.0[d.active];
        let unhandled = d.spans.0.iter().any(|s| !s.is_handled());
        Some(
            COMMANDS
                .iter()
                .filter_map(|&(cmd, label, shortcut)| {
                    if !cmd.starts_with("merge")
                        || matches!(cmd, "mergeActions" | "mergeOpen" | "mergeToggleLayout")
                        || !label.to_lowercase().contains(query)
                    {
                        return None;
                    }
                    if self.merge.stale
                        && (operation(cmd, d.active).is_some() || cmd == "mergeReset")
                    {
                        return None;
                    }
                    let detail = match cmd {
                        "mergeIgnoreCurrent" | "mergeIgnoreIncoming" => {
                            if block.handled[usize::from(cmd == "mergeIgnoreIncoming")] {
                                return None;
                            }
                            "Keep result text"
                        }
                        "mergeRemoveCurrent" | "mergeRemoveIncoming" => {
                            let incoming = cmd == "mergeRemoveIncoming";
                            if !block.includes(incoming) || (!base && !block.includes(!incoming)) {
                                return None;
                            }
                            if block.includes(!incoming) {
                                "Keep other side"
                            } else {
                                "Restore base"
                            }
                        }
                        "mergeRestoreBase"
                            if !base
                                || (!block.manual
                                    && block.choice == Some(Choice::Base)
                                    && block.resolved) =>
                        {
                            return None;
                        }
                        "mergeRestoreBase" => "This conflict only",
                        "mergePendingCurrent"
                        | "mergePendingIncoming"
                        | "mergeSmartAll"
                        | "mergeSmartAllIncoming"
                            if !unhandled =>
                        {
                            return None;
                        }
                        "mergeNextUnresolved" | "mergePrevUnresolved" | "mergeListUnresolved"
                            if !pending =>
                        {
                            return None;
                        }
                        "mergeBase" | "mergeBaseTop" | "mergeBaseCenter" | "mergeToggleBase"
                            if !base =>
                        {
                            return None;
                        }
                        "mergeMixed" if !layout.columns => "Active",
                        "mergeOpenBase" if d.file.base_text.is_none() => return None,
                        "mergeListAutomatic" if d.file.sources.automatic.is_empty() => return None,
                        "mergeToggleAutomatic" if layout.show_automatic => "On",
                        "mergeToggleAutomatic" => "Off",
                        "mergeCompareIncoming" | "mergeCompareCurrent"
                            if d.file.base_text.is_none() =>
                        {
                            return None;
                        }
                        "mergeSmart" | "mergeSmartIncoming"
                            if self.merge.stale || !d.can_combine() =>
                        {
                            return None;
                        }
                        "mergeSmartIncoming" if !d.order_matters() => return None,
                        "mergeSmartAll" | "mergeSmartAllIncoming" => "Skip overlaps & edits",
                        "mergeColumns" if layout.columns => "Active",
                        "mergeBaseTop"
                            if layout.show_base && (layout.columns || !layout.base_center) =>
                        {
                            "Active"
                        }
                        "mergeBaseCenter"
                            if layout.show_base && !layout.columns && layout.base_center =>
                        {
                            "Active"
                        }
                        "mergeToggleBase" if layout.show_base => "Hide",
                        "mergeToggleBase" => "Show",
                        "mergeAllCurrent" | "mergeAllIncoming" => "Keep previous choices",
                        "mergeResetResult" => "Rebuild entire result",
                        "mergeUndo" if d.undo.is_empty() => return None,
                        "mergeRedo" if d.redo.is_empty() => return None,
                        "mergeApply" if !self.ui.merge.ready.get_untracked() => return None,
                        _ => shortcut,
                    };
                    Some(Item {
                        label: label.strip_prefix("Merge: ").unwrap_or(label).into(),
                        icon: "command".into(),
                        action: Action::MergeMenu(id, cmd),
                        detail: detail.into(),
                        active: false,
                        depth: 0,
                    })
                })
                .collect(),
        )
    }

    pub(super) fn close_merge_menu(&mut self) {
        set(self.ui.palette, String::new());
        set(self.ui.choices, vec![]);
        self.focus(Focus::Diff);
    }

    pub(in crate::app) fn merge_jump(&mut self, id: u64, index: usize) -> Result<(), String> {
        if self.merge.epoch != id || self.merge.checking {
            return Ok(());
        }
        let Some(d) = self.merge.draft.as_mut() else {
            return Ok(());
        };
        if !d.spans.0.get(index).is_some_and(|span| !span.resolved) {
            return Ok(());
        }
        d.reveal_unresolved(index);
        if self.ui.palette.get_untracked() == "mergeListUnresolved" {
            self.close_merge_menu();
        }
        self.draw_merge(true)?;
        self.focus(Focus::Diff);
        Ok(())
    }

    /// Unlike a command-palette entry, a mounted button names the block
    /// that was rendered. Do not change the active block until approval.
    pub(in crate::app) fn merge_block(
        &mut self,
        epoch: u64,
        index: usize,
        cmd: &str,
    ) -> Result<(), String> {
        if epoch != self.merge.epoch
            || self.merge.checking
            || !self.merge_visible()
            || !self.ui.palette.get_untracked().is_empty()
        {
            return Ok(());
        }
        let Some(d) = self
            .merge
            .draft
            .as_ref()
            .filter(|d| index < d.spans.0.len())
        else {
            return Ok(());
        };
        if cmd == "mergeFocusBlock" {
            self.release_input();
            let d = self.merge.draft.as_mut().unwrap();
            d.locate(index, false);
            self.draw_merge(true)?;
            self.focus(Focus::Diff);
            return Ok(());
        }
        if cmd == "mergeReset" && index == d.active {
            return self.merge_cmd(cmd);
        }
        let Some(op) = operation(cmd, index).filter(|op| op.target() == Some(index)) else {
            return Ok(());
        };
        self.release_input();
        self.focus(Focus::Diff);
        self.propose_merge_operation(op)
    }

    pub(super) fn merge_operation(&mut self, cmd: &str) -> Result<bool, String> {
        let d = self.merge.draft.as_ref().ok_or("Merge editor is closed")?;
        let mut layout = self.merge.layout;
        if layout_command(&mut layout, cmd) {
            self.merge.layout = layout;
            self.draw_merge(false)?;
            self.ui.merge.resync();
            self.focus(Focus::Diff);
            return Ok(true);
        }
        if matches!(
            cmd,
            "mergeNextUnresolved" | "mergePrevUnresolved" | "mergeListUnresolved"
        ) {
            let Some(index) = d.unresolved_target(cmd != "mergePrevUnresolved") else {
                self.status(if d.has_markers() {
                    "Remove conflict markers in the result"
                } else {
                    "All conflicts resolved"
                });
                return Ok(true);
            };
            if cmd != "mergeListUnresolved" {
                self.merge_jump(self.merge.epoch, index)?;
                return Ok(true);
            }
        }
        if cmd == "mergeListAutomatic" && d.file.sources.automatic.is_empty() {
            self.status("No non-conflicting changes identified in these versions");
            return Ok(true);
        }
        if matches!(
            cmd,
            "mergeActions" | "mergeListUnresolved" | "mergeListAutomatic"
        ) {
            self.merge.list_limit = LIST_PAGE;
            set(self.ui.palette, cmd.into());
            set(self.ui.filter, String::new());
            self.choice = 0;
            self.choices();
            self.focus(Focus::Palette);
            return Ok(true);
        }
        let Some(op) = operation(cmd, d.active) else {
            return Ok(false);
        };
        self.propose_merge_operation(op)?;
        Ok(true)
    }

    fn propose_merge_operation(&mut self, op: Batch) -> Result<(), String> {
        let d = self.merge.draft.as_ref().ok_or("Merge editor is closed")?;
        if self.merge.stale {
            return Err("Move this stale draft to an untitled editor first".into());
        }
        let plan = merge_batch::plan(&d.file, d.buffer.text(), &d.spans, op)?;
        if plan.text == d.buffer.text() && plan.spans == d.spans {
            self.status(if matches!(op, Batch::SmartAll(_)) {
                "No unresolved conflicts can be combined automatically"
            } else {
                "Merge result already matches this choice"
            });
            return Ok(());
        }
        if (plan.manual > 0 && plan.text != d.buffer.text()) || (plan.reset && d.has_manual_edits())
        {
            let path = d.file.path.display();
            let target = op
                .target()
                .map(|i| {
                    let line = d.buffer.line(d.spans.0[i].range.start);
                    format!("\nConflict {} · Result line {line}", i + 1)
                })
                .unwrap_or_default();
            let effect = if plan.reset {
                "Reset rebuilds the entire draft. This replaces manual edits inside and outside conflicts."
            } else {
                "This replaces edits in the affected conflict blocks. Other text is preserved."
            };
            let title = operation_title(op);
            let body = format!(
                "{title}\n{path}{target}\n\nChanged conflicts    {}\nManually edited conflicts    {}\n\n{effect}\n\nCtrl+Z undoes the operation. Files on disk and the Git index stay unchanged.",
                plan.changed, plan.manual
            );
            self.review(Review::MergeUpdate(self.merge.epoch, op), title, body);
        } else {
            self.apply_merge_plan(op, plan)?;
        }
        Ok(())
    }

    pub(in crate::app) fn commit_merge_operation(
        &mut self,
        id: u64,
        op: Batch,
    ) -> Result<(), String> {
        if self.merge.epoch != id
            || self.merge.checking
            || self.merge.stale
            || !self.merge_visible()
        {
            return Err("Merge changed. Review this operation again.".into());
        }
        let d = self.merge.draft.as_ref().ok_or("Merge editor is closed")?;
        self.apply_merge_plan(
            op,
            merge_batch::plan(&d.file, d.buffer.text(), &d.spans, op)?,
        )
    }

    fn apply_merge_plan(&mut self, op: Batch, plan: Plan) -> Result<(), String> {
        let d = self.merge.draft.as_mut().ok_or("Merge editor is closed")?;
        let reset = plan.reset;
        let count = plan.changed;
        let reveal = op
            .target()
            .map_or(plan.text != d.buffer.text(), |index| index != d.active);
        let changed = match op.target() {
            Some(index) => d.apply_block_plan(index, plan)?,
            None => d.apply_plan(plan)?,
        };
        if !changed {
            return Ok(());
        }
        let markers = d.spans.0[d.active].is_handled() && !d.spans.0[d.active].resolved;
        self.draw_merge(reveal)?;
        self.focus(Focus::Diff);
        let change = if let Batch::Ignore(_, incoming) = op {
            let side = if incoming { "Incoming" } else { "Current" };
            if markers {
                format!("{side} ignored · Remove remaining markers before applying")
            } else {
                format!("{side} ignored · Result text unchanged")
            }
        } else if reset {
            "Merge result reset".into()
        } else if count == 1 {
            "1 conflict updated".into()
        } else {
            format!("{count} conflicts updated")
        };
        self.status(format!("{change} · Ctrl+Z to undo"));
        Ok(())
    }
}
