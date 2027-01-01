//! Compare index snapshots without replacing, closing or mutating the draft.
use super::*;
use crate::git::merge_compare::{Comparison, compare};

impl Draft {
    pub(super) fn input_offset(&self, index: usize, incoming: bool) -> usize {
        if !self.editing || index != self.active {
            return 0;
        }
        let span = &self.spans.0[index];
        let head = self.buffer.cursor().head;
        if !span.range.contains(&head) {
            return 0;
        }
        let block = &self.file.conflicts[index];
        let mut offset = self.buffer.line(head) - self.result_line();
        let result = &self.buffer.text()[span.range.clone()];
        if result == &self.file.original[block.range.clone()] {
            // Unmodified marker rows don't exist in the selected input.
            let start = if incoming {
                result
                    .lines()
                    .count()
                    .saturating_sub(1 + block.incoming.lines().count())
            } else {
                1
            };
            offset = offset.saturating_sub(start);
        } else {
            let previous = match (incoming, span.choice) {
                (true, Some(Choice::Both)) => &block.current,
                (false, Some(Choice::IncomingFirst)) => &block.incoming,
                _ => return offset,
            };
            offset = offset.saturating_sub(previous.bytes().filter(|&b| b == b'\n').count());
        }
        offset
    }
}

impl App {
    pub(super) fn step_comparison(&mut self, forward: bool) -> Result<(), String> {
        let incoming = self.merge.comparing.ok_or("No comparison is open")?;
        let n = self
            .merge
            .draft
            .as_ref()
            .ok_or("Merge editor is closed")?
            .file
            .conflicts
            .len();
        self.merge.compare_index = (self.merge.compare_index + if forward { 1 } else { n - 1 }) % n;
        self.compare_merge(incoming)
    }

    pub(super) fn compare_merge(&mut self, incoming: bool) -> Result<(), String> {
        let d = self
            .merge
            .draft
            .as_ref()
            .ok_or("Open a file with conflicts first")?;
        if d.file.base_text.is_none() {
            return Err("No common ancestor in the index for this file".into());
        }
        if self.merge.comparing.is_none() {
            self.merge.compare_index = d.active;
        }
        let index = self.merge.compare_index;
        let file = &d.file;
        self.merge.epoch += 1;
        self.merge.comparing = Some(incoming);
        let title = format!(
            "Base → {}  ·  {}/{}  ·  {}",
            if incoming { "Incoming" } else { "Current" },
            index + 1,
            file.conflicts.len(),
            name(&file.path)
        );
        self.clear_merge_patch();
        let ui = self.ui.scm;
        set(ui.merge_side, Some(incoming));
        set(ui.can_open, false);
        set(ui.title, title);
        set(ui.stats, "Loading…".into());
        self.layout();
        self.focus(Focus::Diff);
        self.status("Comparing index snapshots…");
        self.run_comparison();
        Ok(())
    }

    // Key repeats can advance faster than a large snapshot can be diffed.
    // Only run the latest requested target after the current job completes.
    fn run_comparison(&mut self) {
        let (None, Some(incoming), Some(d)) = (
            self.merge.compare_worker,
            self.merge.comparing,
            &self.merge.draft,
        ) else {
            return;
        };
        let id = self.merge.epoch;
        let index = self.merge.compare_index;
        let offset = d.input_offset(index, incoming);
        let file = d.file.clone();
        self.merge.compare_worker = Some(id);
        let bus = self.bus.clone();
        thread::spawn(move || {
            bus.post(Message::MergeCompared(
                id,
                compare(&file, index, incoming, offset),
            ))
        });
    }

    pub(in crate::app) fn merge_compared(&mut self, id: u64, result: Result<Comparison, String>) {
        if self.merge.compare_worker != Some(id) {
            return;
        }
        self.merge.compare_worker = None;
        if self.merge.epoch != id || self.merge.comparing.is_none() {
            self.run_comparison();
            return;
        }
        match result {
            Ok(Comparison { patch, focus, line }) => {
                self.show_merge_patch(patch, focus);
                self.status(format!("Read-only snapshot · Line {line} · Alt+PageUp/PageDown switches conflict · Esc returns to merge"));
            }
            Err(error) => {
                let _ = self.return_to_merge();
                self.status(error);
            }
        }
    }

    pub(super) fn return_to_merge(&mut self) -> Result<(), String> {
        self.merge.comparing = None;
        self.clear_merge_patch();
        self.layout();
        self.draw_merge(false)?;
        self.focus(Focus::Diff);
        Ok(())
    }
}
