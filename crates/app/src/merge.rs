//! Merge drafts remain separate from the document until explicitly applied.
//! An apply is an editor transaction, never a write to the worktree or index.
#[path = "merge_actions.rs"]
mod actions;
#[path = "merge_comparison.rs"]
mod comparison;
#[path = "merge_draft.rs"]
mod draft;
#[path = "merge_snapshot.rs"]
mod snapshot;
use super::*;
use crate::git::merge::{self, Choice, Merge};
use draft::Draft;

#[derive(Default)]
pub(super) struct State {
    list_limit: usize,
    pub(super) layout: devet_storage::MergeLayout,
    epoch: u64,
    target: Option<PathBuf>,
    draft: Option<Draft>,
    checking: bool,
    // Keep the draft mounted while its read-only snapshot diff is visible.
    comparing: Option<bool>,
    compare_index: usize,
    compare_worker: Option<u64>,
    snapshot: Option<snapshot::DocumentView>,
    parked: HashMap<PathBuf, Draft>,
    stale: bool,
}

impl App {
    pub(super) fn merge_editing(&self) -> bool {
        self.merge_visible()
            && self.merge_input_side().is_none()
            && self.merge.draft.as_ref().is_some_and(|d| d.editing)
    }
    pub(super) fn merge_selected(&self) -> Option<&str> {
        if let Some(doc) = &self.merge.snapshot {
            return Some(doc.preview.buffer().selected()).filter(|s| !s.is_empty());
        }
        self.merge
            .draft
            .as_ref()
            .filter(|_| self.merge_editing())
            .map(|d| d.buffer.selected())
            .filter(|s| !s.is_empty())
    }
    pub(super) fn merge_input(
        &mut self,
        key: &str,
        text: &str,
        ctrl: bool,
        shift: bool,
    ) -> Result<(), String> {
        if self.merge.checking
            || !self.merge_visible()
            || self.merge_input_side().is_some()
            || !self.ui.palette.get_untracked().is_empty()
        {
            return Ok(());
        }
        let d = self.merge.draft.as_mut().ok_or("Merge editor is closed")?;
        d.edit(key, text, ctrl, shift)?;
        self.draw_merge(false)
    }
    pub(super) fn merge_point(&mut self, id: u64, at: usize, extend: bool) -> Result<(), String> {
        if self.snapshot_open()
            && id == self.merge.epoch
            && self.ui.palette.get_untracked().is_empty()
        {
            return self.snapshot_point(at, extend);
        }
        if self.merge.checking
            || !self.merge_visible()
            || id != self.merge.epoch
            || !self.ui.palette.get_untracked().is_empty()
        {
            return Ok(());
        }
        let Some(d) = self.merge.draft.as_mut() else {
            return Ok(());
        };
        d.point(at, extend);
        self.release_input();
        self.draw_merge(false)?;
        self.focus(Focus::Diff);
        Ok(())
    }
    pub(super) fn confirm_merge_close(&mut self, exit: bool) -> bool {
        let mut paths = vec![];
        if exit {
            paths.extend(
                self.merge
                    .parked
                    .values()
                    .filter(|d| d.has_manual_edits())
                    .map(|d| d.file.path.display().to_string()),
            );
        }
        if let Some(d) = self.merge.draft.as_ref().filter(|d| d.has_manual_edits()) {
            paths.push(d.file.path.display().to_string());
        }
        if paths.is_empty() {
            return false;
        }
        paths.sort();
        let action = if exit {
            "Discard merge drafts and exit"
        } else {
            "Discard merge edits"
        };
        let files = paths.join("\n");
        let body = format!(
            "Unapplied edits\n\n{files}\n\nDiscard these edits? Files on disk will not change.\nTo recover a draft, cancel and run Merge: Move Draft to Untitled Editor."
        );
        self.review(Review::DiscardMerge(self.merge.epoch, exit), action, body);
        true
    }
    pub(super) fn discard_merge(&mut self, id: u64, exit: bool) -> Result<(), String> {
        if self.merge.epoch != id {
            return Err("Merge changed. Review the draft again.".into());
        }
        if exit {
            return self.finish_exit();
        }
        self.merge.draft = None;
        self.scm_cmd("closeDiff")
    }
    pub(super) fn merge_open(&self) -> bool {
        self.merge.target.is_some()
    }
    pub(super) fn merge_visible(&self) -> bool {
        self.merge_open() && self.merge.comparing.is_none() && self.merge.snapshot.is_none()
    }
    pub(super) fn merge_draft_rows(&self, query: &str) -> Vec<Item> {
        let mut paths = self
            .merge
            .parked
            .keys()
            .chain(self.merge.draft.iter().map(|d| &d.file.path))
            .filter(|p| p.to_string_lossy().to_lowercase().contains(query))
            .collect::<Vec<_>>();
        paths.sort();
        paths
            .into_iter()
            .map(|path| Item {
                label: name(path),
                detail: path.display().to_string(),
                icon: ui::icon(&name(path)).into(),
                depth: 0,
                active: false,
                action: Action::MergeDraft(self.merge.epoch, path.clone()),
            })
            .collect()
    }
    // This recovery path also works after Git has removed the unmerged
    // entries. It must never bind the recovered text to an existing path.
    pub(super) fn take_merge_draft(&mut self, id: u64, path: &Path) -> Result<(), String> {
        if self.merge.epoch != id || self.merge.checking {
            return Err("Merge changed. Select the draft again.".into());
        }
        let draft = if self.merge.target.as_deref() == Some(path) {
            self.merge.draft.take()
        } else {
            self.merge.parked.remove(path)
        }
        .ok_or("Merge draft no longer available")?;
        let line = draft.buffer.line(draft.buffer.cursor().head);
        self.tabs.new_draft(draft.buffer.text());
        self.show(Some((line, 1)));
        self.status(format!("Recovered {} · save to a new path", name(path)));
        Ok(())
    }
    pub(super) fn drop_merge(&mut self) {
        if self.merge_open() || self.snapshot_open() {
            self.release_input();
            if self.merge.snapshot.is_some() {
                self.ui.snapshot.clear();
                // The find field is about to disappear. The caller can now
                // restore the underlying Diff or refocus the editor.
                if self.focus == Focus::SnapshotFind {
                    self.focus = Focus::Diff;
                }
            }
            if self.merge.comparing.is_some() {
                self.clear_merge_patch();
            }
            if matches!(
                self.ui.palette.get_untracked().as_str(),
                "mergeActions" | "mergeListUnresolved" | "mergeListAutomatic"
            ) {
                self.close_merge_menu();
            }
            // Switching tabs should retain review decisions even if no
            // character was edited. Explicit close discards these below.
            if let Some(d) = self
                .merge
                .draft
                .take()
                .filter(|d| d.has_manual_edits() || !d.undo.is_empty())
            {
                self.merge.parked.insert(d.file.path.clone(), d);
            }
            self.merge = State {
                layout: self.merge.layout,
                parked: std::mem::take(&mut self.merge.parked),
                epoch: self.merge.epoch + 1,
                ..Default::default()
            };
            self.ui.merge.clear(self.merge.epoch);
        }
    }
    fn check_merge_doc(&self, path: &Path, original: Option<&str>) -> Result<(), String> {
        if self.git_writing() || self.files.busy {
            return Err("Wait for the workspace operation to finish".into());
        }
        if let Some(id) = self.tabs.find_path(path)
            && let Some(doc) = self.tabs.docs.iter().find(|d| d.id == id)
            && (doc.dirty() || original.is_some_and(|raw| doc.disk_text() != raw))
        {
            return Err("Editor differs from disk. Save or reload the conflict file first.".into());
        }
        Ok(())
    }
    pub(super) fn begin_merge(&mut self, path: PathBuf) -> Result<(), String> {
        let repo = self.repository()?;
        if !repo.changes.iter().any(|c| c.kind == 'U' && c.path == path) {
            return Err("No unmerged file at this path".into());
        }
        let root = repo.root.clone();
        let target = root.join(&path);
        self.check_merge_doc(&target, None)?;
        if self.merge.target.as_ref() == Some(&target) {
            if self.merge.snapshot.is_some() {
                return self.snapshot_cmd("mergeReturn");
            }
            if self.merge.comparing.is_some() {
                return self.return_to_merge();
            }
            self.focus(Focus::Diff);
            return Ok(());
        }
        self.scm_cmd("closeDiff")?;
        self.hide_find();
        self.hide_suggestions();
        self.merge.epoch += 1;
        let epoch = self.merge.epoch;
        self.merge.target = Some(target);
        let ui = self.ui.merge;
        ui.clear(epoch);
        set(ui.path, path.to_string_lossy().replace('\\', "/"));
        self.layout();
        self.focus(Focus::Diff);
        self.status("Reading conflict stages…");
        let bus = self.bus.clone();
        thread::spawn(move || bus.post(Message::MergeLoaded(epoch, merge::load(&root, &path))));
        Ok(())
    }
    pub(super) fn merge_loaded(&mut self, id: u64, result: Result<Merge, String>) {
        if id != self.merge.epoch || !self.merge_open() || self.merge.draft.is_some() {
            return;
        }
        let ready = result.and_then(|file| {
            if Some(&file.path) != self.merge.target.as_ref() || file.conflicts.is_empty() {
                return Err("No text conflicts to resolve".into());
            }
            self.check_merge_doc(&file.path, Some(&file.original))?;
            self.merge.draft = Some(
                if let Some(d) = self
                    .merge
                    .parked
                    .remove(&file.path)
                    .filter(|d| d.has_manual_edits() || *d.file == file)
                {
                    self.merge.stale = *d.file != file;
                    d
                } else {
                    Draft::new(file)
                },
            );
            self.draw_merge(true)
        });
        if let Err(e) = ready {
            let _ = self.scm_cmd("closeDiff");
            self.status(e.clone());
            set(self.ui.scm.error, e);
        } else {
            set(self.ui.scm.error, String::new());
            self.focus(Focus::Diff);
            if !self.merge.stale && !self.merge_editing() {
                self.status("Accept a side or edit the result · Ctrl+L selects a conflict · Ctrl+Enter applies");
            }
        }
    }
    fn draw_merge(&mut self, reveal: bool) -> Result<(), String> {
        let d = self.merge.draft.as_mut().ok_or("Merge editor is closed")?;
        if !reveal && d.editing {
            d.follow_page();
        }
        let line = d.result_line();
        let file = &d.file;
        let unresolved = d.spans.0.iter().filter(|v| !v.is_handled()).count();
        let blocked = d
            .spans
            .0
            .iter()
            .filter(|v| v.is_handled() && !v.resolved)
            .count();
        let leftover = unresolved == 0 && (blocked > 0 || d.has_markers());
        let ui = self.ui.merge;
        ui.layout(self.merge.layout);
        ui.availability(
            !self.merge.stale && d.can_combine(),
            file.base_text.is_some(),
        );
        self.merge.epoch += 1;
        set(ui.epoch, self.merge.epoch);
        set(ui.can_undo, !d.undo.is_empty());
        set(ui.can_redo, !d.redo.is_empty());
        set(
            ui.progress,
            if blocked > 0 {
                format!(
                    "{} / {} · {unresolved} pending · {blocked} with markers",
                    d.active + 1,
                    d.spans.0.len()
                )
            } else {
                format!(
                    "{} / {}    ·    {unresolved} unresolved",
                    d.active + 1,
                    d.spans.0.len()
                )
            },
        );
        set(
            ui.ready,
            unresolved == 0 && !leftover && !self.merge.stale && !self.merge.checking,
        );
        set(ui.checking, self.merge.checking);
        let cursor = d.editing.then(|| d.buffer.cursor());
        if reveal {
            d.source_page = 0;
            d.result_page = (line - 1) / ui::MERGE_PAGE;
        }
        let changed = ui.render(
            file,
            d.active,
            &d.spans,
            &d.buffer,
            &mut d.source_page,
            &mut d.result_page,
            cursor,
        );
        if reveal || cursor.is_some() {
            ui.scroll(&self.scope, reveal.then_some((line - 1) % ui::MERGE_PAGE));
        } else if changed {
            ui.resync();
        }
        if self.merge.stale {
            set(
                ui.progress,
                "Stale draft · copy changes before closing".into(),
            );
            self.status("Merge inputs changed · copy edits, discard this draft and reopen");
        } else if leftover {
            if blocked == 0 {
                set(ui.progress, "Markers remain in result".into());
            }
            self.status("Remove conflict markers before applying · F2 edits the result");
        } else if let Some(cursor) = cursor {
            let row = d.buffer.line(cursor.head);
            let col = d.buffer.text()[d.buffer.line_start(row)..cursor.head]
                .chars()
                .count()
                + 1;
            self.status(format!("Editing result · Ln {row}, Col {col} · Ctrl+L selects conflict · Esc returns to preview"));
        } else if !self.merge.checking {
            self.status("Merge preview · F2 edits result · Ctrl+Enter applies");
        }
        Ok(())
    }
    pub(super) fn merge_click(&mut self, id: u64, cmd: &str) -> Result<(), String> {
        if self.merge.epoch != id {
            return Ok(());
        }
        if self.standalone_snapshot_open() {
            if self.ui.palette.get_untracked().is_empty() {
                return self.snapshot_cmd(cmd);
            }
            return Ok(());
        }
        if !self.merge_open() {
            return Ok(());
        }
        if self.ui.palette.get_untracked() == "mergeActions" {
            self.close_merge_menu();
        }
        self.merge_cmd(cmd)
    }
    pub(super) fn reopen_block(&mut self, epoch: u64, index: usize) -> Result<(), String> {
        if self.merge.epoch != epoch
            || self.merge.checking
            || self.merge.stale
            || !self.merge_visible()
        {
            return Err("Merge changed. Review this operation again.".into());
        }
        let d = self
            .merge
            .draft
            .as_mut()
            .filter(|d| d.active == index)
            .ok_or("Conflict changed")?;
        let span = &d.spans.0[index];
        let original = &d.file.original[d.file.conflicts[index].range.clone()];
        let reveal = &d.buffer.text()[span.range.clone()] != original;
        d.accept(None)?;
        self.draw_merge(reveal)?;
        self.focus(Focus::Diff);
        Ok(())
    }
    pub(super) fn merge_cmd(&mut self, cmd: &str) -> Result<(), String> {
        if self.snapshot_open() {
            return self.snapshot_cmd(cmd);
        }
        if let Some(incoming) = self.merge.comparing {
            match cmd {
                "mergeClose" | "mergeReturn" | "mergeOpen" => return self.return_to_merge(),
                "mergeCompareCurrent" | "mergeCompareIncoming" => {}
                "mergeOtherSide" => return self.compare_merge(!incoming),
                "mergePrev" | "mergeNext" => return self.step_comparison(cmd == "mergeNext"),
                _ => return Err("Return to the merge editor to change the result".into()),
            }
        }
        if cmd == "mergeDrafts" {
            if self.merge.checking {
                return Err("Checking merge inputs…".into());
            }
            if self.merge.parked.is_empty() && self.merge.draft.is_none() {
                return Err("No merge drafts in this session".into());
            }
            set(self.ui.palette, cmd.into());
            set(self.ui.filter, String::new());
            self.choice = 0;
            self.choices();
            self.focus(Focus::Palette);
            return Ok(());
        }
        if cmd == "mergeOpen" {
            let current = self.tabs.current().and_then(|d| d.path.as_deref());
            let repo = self.repository()?;
            let file = repo
                .changes
                .iter()
                .filter(|c| c.kind == 'U')
                .min_by_key(|c| Some(repo.root.join(&c.path).as_path()) != current)
                .ok_or("No unmerged files. Refresh Source Control.")?;
            return self.begin_merge(file.path.clone());
        }
        if cmd == "mergeClose" {
            if self.confirm_merge_close(false) {
                return Ok(());
            }
            return self.discard_merge(self.merge.epoch, false);
        }
        if self.merge.checking {
            return Err("Checking merge inputs…".into());
        }
        if self.merge.draft.is_none() {
            return Err("Open a file with conflicts first".into());
        }
        if cmd == "mergeToggleInput" {
            let side = if self.merge_input_side() == Some(0) {
                2
            } else {
                0
            };
            self.focus(Focus::Diff);
            self.ui.merge.focus_input(&self.scope, Some(side));
            self.status(if side == 0 {
                "Current · Enter preview · Alt+I ignore · Alt+R remove · Alt+F6 switch"
            } else {
                "Incoming · Enter preview · Alt+I ignore · Alt+R remove · Alt+F6 switch"
            });
            return Ok(());
        }
        if cmd == "mergeFocusResult" {
            self.release_input();
            self.draw_merge(false)?;
            self.focus(Focus::Diff);
            return Ok(());
        }
        self.release_input();
        self.focus(Focus::Diff);
        if let Some(side) = snapshot::side(cmd) {
            return self.start_snapshot(side, None);
        }
        if matches!(cmd, "mergeCompareCurrent" | "mergeCompareIncoming") {
            return self.compare_merge(cmd == "mergeCompareIncoming");
        }
        if self.merge_operation(cmd)? {
            return Ok(());
        }
        let d = self.merge.draft.as_mut().unwrap();
        let n = d.spans.0.len();
        let mut reveal = true;
        match cmd {
            "mergeReset" => {
                if self.merge.stale {
                    return Err("Move this stale draft to an untitled editor first".into());
                }
                let index = d.active;
                let span = &d.spans.0[index];
                if span.manual && !span.range.is_empty() {
                    let line = d.result_line();
                    let path = d.file.path.display();
                    let body = format!(
                        "Restore original conflict markers\n{path}\nConflict {} · Result line {line}\n\nThis replaces manual edits inside the conflict. Ctrl+Z restores them. The working file and index stay unchanged.",
                        index + 1
                    );
                    self.review(
                        Review::MergeReopen(self.merge.epoch, index),
                        "Restore conflict markers",
                        body,
                    );
                    return Ok(());
                }
                return self.reopen_block(self.merge.epoch, index);
            }
            "mergeNext" => d.locate((d.active + 1) % n, false),
            "mergePrev" => d.locate((d.active + n - 1) % n, false),
            "mergeEdit" => {
                d.editing = !d.editing;
                reveal = false;
            }
            "mergeSelect" => {
                d.editing = true;
                d.locate(d.active, true);
            }
            "mergeUndo" | "mergeRedo" => {
                d.history(cmd == "mergeUndo")?;
                reveal = false;
            }
            "mergeSourceNext" | "mergeSourcePrev" => {
                d.turn_input_page(
                    cmd == "mergeSourceNext",
                    self.ui.merge.source_pages.get_untracked(),
                );
                reveal = false;
            }
            "mergePageNext" | "mergePagePrev" => {
                d.turn_result_page(cmd == "mergePageNext");
                reveal = false;
            }
            "mergeApply" => {
                if let Some(index) = d.first_unresolved() {
                    let markers = d.spans.0[index].is_handled();
                    d.locate(index, false);
                    self.draw_merge(true)?;
                    if markers {
                        return Err("This conflict still contains markers. Edit it or accept a version before applying.".into());
                    }
                    return Err("Resolve each conflict or remove its markers first".into());
                }
                if self.merge.stale {
                    return Err("Stale merge draft. Copy your edits and reopen.".into());
                }
                if d.has_markers() {
                    return Err("Remove conflict markers before applying".into());
                }
                let file = d.file.clone();
                self.check_merge_doc(&file.path, Some(&file.original))?;
                self.merge.checking = true;
                self.draw_merge(true)?;
                let id = self.merge.epoch;
                let bus = self.bus.clone();
                self.status("Checking index and working file…");
                thread::spawn(move || bus.post(Message::MergeChecked(id, file.verify())));
                return Ok(());
            }
            _ => return Err("Unknown merge command".into()),
        }
        self.draw_merge(reveal)?;
        if matches!(
            cmd,
            "mergeSourceNext" | "mergeSourcePrev" | "mergePageNext" | "mergePagePrev"
        ) {
            self.ui.merge.scroll(&self.scope, None);
        }
        self.focus(Focus::Diff);
        Ok(())
    }
    pub(super) fn merge_checked(&mut self, id: u64, result: Result<(), String>) {
        if id != self.merge.epoch || !self.merge.checking {
            return;
        }
        self.merge.checking = false;
        if let Err(e) = result.and_then(|_| self.finish_merge()) {
            let _ = self.draw_merge(true);
            self.status(e.clone());
            set(self.ui.scm.error, e);
        }
    }
    fn finish_merge(&mut self) -> Result<(), String> {
        let d = self.merge.draft.as_ref().ok_or("Merge closed")?;
        let file = &d.file;
        self.check_merge_doc(&file.path, Some(&file.original))?;
        // The disk watcher may deliver after the verification worker. Recheck
        // its exact bytes before changing even an unopened editor buffer.
        if workspace::read(&file.path)? != file.original {
            return Err("Working file changed. Reopen the merge editor.".into());
        }
        let line = if d.editing {
            d.buffer.line(d.buffer.cursor().head)
        } else {
            d.result_line()
        };
        let edits = d.edits()?;
        let id = self.open_buffer(file.path.clone(), file.original.clone());
        let doc = self.tabs.docs.iter_mut().find(|d| d.id == id).unwrap();
        let revision = doc.revision;
        self.editors
            .entry(id)
            .or_default()
            .replace_disk_lines(doc, revision, edits)?;
        self.merge.draft = None;
        self.show(Some((line, 1)));
        self.edited();
        self.status("Merge applied · Ctrl+Z to undo · Save before staging");
        Ok(())
    }
}

#[cfg(test)]
#[path = "merge_tests.rs"]
mod tests;
