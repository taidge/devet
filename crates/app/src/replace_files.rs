//! A replacement preview owns immutable before/after pairs. Approval applies only
//! the reviewed subset to editor buffers, after a second read of every target.
use super::*;
use workspace::{FileReplacement, ScopeFilter};

const MATCH_PAGE: usize = 20;

struct Selection {
    excluded: HashSet<usize>,
    // Freeze the exact partial result for both the comparison and approval.
    // A fully selected file uses its original immutable "after" instead.
    after: String,
}

#[derive(Default)]
struct Comparisons {
    running: bool,
    pending: Option<(u64, String, String, String)>,
}

#[derive(Default)]
pub(super) struct Batch {
    id: u64,
    loading: bool,
    checking: bool,
    files: Vec<FileReplacement>,
    partial: HashMap<usize, Selection>,
    pages: HashMap<usize, usize>,
    selected: Option<usize>,
    focused: Option<usize>,
    comparisons: std::sync::Arc<std::sync::Mutex<Comparisons>>,
    comparison: Option<u64>,
    pub(super) showing: bool,
}
impl Batch {
    pub(super) fn active(&self) -> bool {
        self.loading || !self.files.is_empty()
    }
    pub(super) fn owns(&self, token: u64) -> bool {
        self.comparison == Some(token)
    }
    fn included(&self) -> impl Iterator<Item = (usize, &FileReplacement)> {
        self.files
            .iter()
            .enumerate()
            .filter(|(i, f)| self.count(*i) != 0 && self.after(*i) != f.before)
    }
    fn count(&self, index: usize) -> usize {
        self.files[index].count - self.partial.get(&index).map_or(0, |s| s.excluded.len())
    }
    fn after(&self, index: usize) -> &str {
        self.partial
            .get(&index)
            .map_or(&self.files[index].after, |s| &s.after)
    }
    fn enabled(&self, index: usize, hit: usize) -> bool {
        self.partial
            .get(&index)
            .is_none_or(|s| !s.excluded.contains(&hit))
    }
    fn toggle(&mut self, index: usize, hit: Option<usize>) -> Result<(), String> {
        let file = &self.files[index];
        let excluded = if let Some(hit) = hit {
            let mut excluded = self
                .partial
                .get(&index)
                .map(|s| s.excluded.clone())
                .unwrap_or_default();
            if !excluded.insert(hit) {
                excluded.remove(&hit);
            }
            excluded
        } else if self.partial.contains_key(&index) {
            // A mixed checkbox restores the whole file.
            HashSet::new()
        } else {
            (0..file.count).collect()
        };
        if excluded.is_empty() {
            self.partial.remove(&index);
        } else {
            let after = file.render(&excluded)?;
            self.partial.insert(index, Selection { excluded, after });
        }
        self.id += 1;
        Ok(())
    }
}

impl App {
    pub(super) fn search_inputs(&self) -> (ScopeFilter, HashMap<PathBuf, String>) {
        let ui = self.ui.batch;
        let scope = ScopeFilter {
            include: ui.include.get_untracked(),
            exclude: ui.exclude.get_untracked(),
        };
        let open = self
            .tabs
            .docs
            .iter()
            .filter_map(|d| {
                let path = d.path.as_ref()?;
                (d.search_config().is_none() && path.starts_with(&self.root))
                    .then(|| (path.clone(), d.text.clone()))
            })
            .collect();
        (scope, open)
    }

    pub(super) fn search_tab(&mut self, backwards: bool) {
        let mut order = vec![Focus::Search];
        if self.ui.batch.details.get_untracked() {
            order.extend([Focus::Include, Focus::Exclude]);
        }
        order.push(Focus::SearchReplace);
        let pos = order.iter().position(|&f| f == self.focus).unwrap_or(0);
        self.focus(order[(pos + if backwards { order.len() - 1 } else { 1 }) % order.len()]);
    }

    pub(super) fn reset_batch(&mut self) {
        self.clear_preview();
        let ui = self.ui.batch;
        for field in [ui.replace, ui.include, ui.exclude] {
            set(field, String::new());
        }
        set(ui.details, false);
    }
    pub(super) fn clear_preview(&mut self) {
        self.batch.comparisons.lock().unwrap().pending = None;
        if let Some(token) = self.batch.comparison {
            if token == self.comparison {
                self.comparison += 1;
            }
            if self.diff_open() && self.batch.showing {
                let _ = self.scm_cmd("closeDiff");
            }
        }
        self.batch = Batch {
            id: self.batch.id + 1,
            ..Default::default()
        };
        set(self.ui.batch.files, vec![]);
        set(self.ui.batch.apply, String::new());
    }
    pub(super) fn update_hits(&mut self) {
        if !self.batch.active() && !self.ui.query.get_untracked().is_empty() {
            self.search_version += 1;
            self.search();
        }
    }
    pub(super) fn search_field(&mut self, field: Focus, value: String) {
        let ui = self.ui.batch;
        match field {
            Focus::Include => set(ui.include, value),
            Focus::Exclude => set(ui.exclude, value),
            Focus::SearchReplace => {
                set(ui.replace, value);
                if !self.batch.active() {
                    return;
                }
            }
            _ => return,
        }
        self.search_version += 1;
        self.search();
    }

    pub(super) fn batch_command(&mut self, cmd: &str) -> Result<(), String> {
        match cmd {
            "searchScope" => {
                let show = !self.ui.batch.details.get_untracked();
                set(self.ui.batch.details, show);
                self.focus(if show { Focus::Include } else { Focus::Search });
            }
            "searchRefresh" => {
                self.search_version += 1;
                self.search();
            }
            "applyFiles" => {
                let files = self.batch.included().count();
                if files == 0 || self.batch.checking {
                    return Err("Select files in the preview first".into());
                }
                let matches: usize = self
                    .batch
                    .included()
                    .map(|(i, _)| self.batch.count(i))
                    .sum();
                let mut body = format!(
                    "Replace {} in {}?\nChanges stay unsaved. Undo is available per file.\n",
                    match_label(matches),
                    file_label(files)
                );
                for (i, f) in self.batch.included().take(6) {
                    body.push_str(&format!(
                        "\n{}  ·  {} of {}",
                        relative(&self.root, &f.path),
                        self.batch.count(i),
                        f.count
                    ));
                }
                if files > 6 {
                    body.push_str(&format!("\n… and {} more", files - 6));
                }
                self.review(
                    Review::ReplaceFiles(self.batch.id),
                    "Apply to editors",
                    body,
                );
            }
            "previewFiles" => {
                if self.batch.loading || self.batch.checking {
                    return Ok(());
                }
                self.panel = "searching";
                self.layout();
                let query = self.ui.query.get_untracked();
                if query.is_empty() {
                    self.focus(Focus::Search);
                    return Err("Enter a search term".into());
                }
                self.clear_preview();
                self.search_version += 1;
                self.batch.loading = true;
                set(self.ui.hits, vec![]);
                set(self.ui.summary, "Preparing preview…".into());
                let (scope, open) = self.search_inputs();
                let options = self.ui.search_options.get_untracked();
                let replacement =
                    crate::language::normalize(&self.ui.batch.replace.get_untracked());
                let (bus, id, root) = (self.bus.clone(), self.batch.id, self.root.clone());
                thread::spawn(move || {
                    bus.post(Message::Preview(
                        id,
                        workspace::preview_scoped(
                            &root,
                            &query,
                            options,
                            &replacement,
                            &scope,
                            &open,
                        ),
                    ));
                });
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    pub(super) fn preview_ready(&mut self, id: u64, result: Result<Vec<FileReplacement>, String>) {
        if id != self.batch.id || !self.batch.loading {
            return;
        }
        self.batch.loading = false;
        match result {
            Err(e) => {
                set(self.ui.summary, "Preview unavailable".into());
                self.status(e);
            }
            Ok(files) if files.is_empty() => set(self.ui.summary, "No changes to preview".into()),
            Ok(files) => {
                self.batch.files = files;
                self.batch.pages.insert(0, 0);
                self.preview_rows();
                if self.panel == "searching" && self.ui.palette.get_untracked().is_empty() {
                    let _ = self.preview_row(id, 0, false);
                }
            }
        }
    }

    fn preview_rows(&self) {
        let batch = &self.batch;
        let matches: usize = (0..batch.files.len()).map(|i| batch.count(i)).sum();
        let total: usize = batch.files.iter().map(|file| file.count).sum();
        let count = batch.included().count();
        set(
            self.ui.batch.apply,
            if count == 0 || batch.checking {
                String::new()
            } else {
                format!("Apply ({count})…")
            },
        );
        set(
            self.ui.summary,
            if count == 0 && matches > 0 {
                format!("{matches}/{total} selected · No changes")
            } else {
                format!(
                    "{matches}/{total} matches · {count}/{} files",
                    batch.files.len()
                )
            },
        );
        let mut rows = Vec::new();
        for (idx, file) in batch.files.iter().enumerate() {
            let start = batch.pages.get(&idx).copied();
            let checked = batch.count(idx);
            let mixed = checked > 0 && checked < file.count;
            let icon = match (start.is_some(), mixed) {
                (true, true) => "partial-open",
                (false, true) => "partial",
                (true, false) => "file-open",
                (false, false) => "file",
            };
            rows.push(Item {
                label: relative(&self.root, &file.path),
                detail: format!(
                    "{}{checked}/{}",
                    if batch.selected == Some(idx) {
                        "› "
                    } else {
                        ""
                    },
                    file.count
                ),
                action: Action::PreviewRow(batch.id, idx, false),
                active: checked > 0,
                icon: icon.into(),
                depth: 0,
            });
            let Some(start) = start else { continue };
            let end = (start + MATCH_PAGE).min(file.count);
            let page = |to, label: &str| Item {
                label: label.to_owned(),
                detail: format!("{}–{} / {}", start + 1, end, file.count),
                action: Action::PreviewPage(batch.id, idx, to),
                active: false,
                icon: "page".into(),
                depth: 1,
            };
            if start > 0 {
                rows.push(page(start - MATCH_PAGE, "Previous matches"));
            }
            for hit in start..end {
                let change = &file.changes[hit];
                let original = &file.before[change.before.clone()];
                let replacement = &file.after[change.after.clone()];
                let focused = batch.selected == Some(idx) && batch.focused == Some(hit);
                rows.push(Item {
                    label: format!(
                        "{}:{}   {} → {}",
                        change.line,
                        change.column,
                        snippet(original),
                        snippet(replacement)
                    ),
                    detail: change.preview.clone(),
                    action: Action::PreviewMatch(batch.id, idx, hit, false),
                    active: batch.enabled(idx, hit),
                    icon: if focused { "focus" } else { "match" }.into(),
                    depth: 1,
                });
            }
            if end < file.count {
                rows.push(page(end, "Next matches"));
            }
        }
        set(self.ui.batch.files, rows);
    }

    fn valid_preview(&self, id: u64, index: usize) -> bool {
        id == self.batch.id && !self.batch.checking && index < self.batch.files.len()
    }

    pub(super) fn preview_page(
        &mut self,
        id: u64,
        index: usize,
        start: usize,
    ) -> Result<(), String> {
        if !self.valid_preview(id, index) {
            return Ok(());
        }
        let current = self.batch.pages.get(&index).copied();
        if start == usize::MAX && current.is_some() {
            self.batch.pages.remove(&index);
        } else if start < self.batch.files[index].count
            && current.map_or(start == 0, |old| old.abs_diff(start) == MATCH_PAGE)
        {
            self.batch.pages.insert(index, start);
        } else {
            return Ok(());
        }
        self.batch.id += 1;
        self.preview_rows();
        Ok(())
    }

    pub(super) fn preview_row(
        &mut self,
        id: u64,
        index: usize,
        toggle: bool,
    ) -> Result<(), String> {
        if !self.valid_preview(id, index) {
            return Ok(());
        }
        if toggle {
            self.batch.toggle(index, None)?;
            if self.batch.selected != Some(index) {
                self.preview_rows();
                return Ok(());
            }
        }
        self.preview_diff(index, None, false)
    }

    pub(super) fn preview_match(
        &mut self,
        id: u64,
        index: usize,
        hit: usize,
        toggle: bool,
    ) -> Result<(), String> {
        if !self.valid_preview(id, index)
            || hit >= self.batch.files[index].count
            || !self
                .batch
                .pages
                .get(&index)
                .is_some_and(|&start| (start..start + MATCH_PAGE).contains(&hit))
        {
            return Ok(());
        }
        if toggle {
            self.batch.toggle(index, Some(hit))?;
        }
        self.preview_diff(index, Some(hit), !toggle)
    }

    fn preview_diff(
        &mut self,
        index: usize,
        hit: Option<usize>,
        isolate: bool,
    ) -> Result<(), String> {
        let file = &self.batch.files[index];
        let path = relative(&self.root, &file.path);
        let (title, after) = if let Some(hit) = hit.filter(|_| isolate) {
            let change = &file.changes[hit];
            let label = if self.batch.enabled(index, hit) {
                "Match"
            } else {
                "Excluded match"
            };
            let only = (0..file.count).filter(|&i| i != hit).collect();
            (
                format!("{label} · {path} · {}:{}", change.line, change.column),
                file.render(&only)?,
            )
        } else {
            (
                format!(
                    "Replace · {path} · {}/{}",
                    self.batch.count(index),
                    file.count
                ),
                self.batch.after(index).to_owned(),
            )
        };
        let before = file.before.clone();
        self.comparison += 1;
        self.batch.comparison = Some(self.comparison);
        self.batch.selected = Some(index);
        self.batch.focused = hit;
        self.preview_rows();

        // Never leave the old checked subset on screen if this comparison
        // is cancelled, fails, or a newer action invalidates its response.
        if self.batch.showing && self.diff_open() {
            self.scm_cmd("closeDiff")?;
        }
        if !self.ui.palette.get_untracked().is_empty() {
            return Ok(());
        }
        let token = self.comparison;
        let queue = self.batch.comparisons.clone();
        let mut state = queue.lock().unwrap();
        state.pending = Some((token, title, before, after));
        if state.running {
            return Ok(());
        }
        state.running = true;
        drop(state);
        let bus = self.bus.clone();
        thread::spawn(move || {
            loop {
                // Coalesce rapid checkbox changes to one active and one latest
                // comparison. Each response is still checked by the workbench.
                let (token, title, before, after) = {
                    let mut state = queue.lock().unwrap();
                    let Some(request) = state.pending.take() else {
                        state.running = false;
                        break;
                    };
                    request
                };
                bus.post(Message::Comparison(
                    token,
                    compare::compare_text(&before, &after).map(|p| (title, p)),
                ));
            }
        });
        Ok(())
    }

    pub(super) fn check_replacements(&mut self, id: u64) -> Result<(), String> {
        if self.batch.id != id || self.batch.checking {
            return Err("Preview expired. Preview replacements again".into());
        }
        if self.files.busy || self.git_writing() {
            return Err("Wait for workspace operations to finish".into());
        }
        let targets: Vec<_> = self
            .batch
            .included()
            .map(|(i, f)| (i, f.path.clone()))
            .collect();
        if targets.is_empty() {
            return Err("No files selected".into());
        }
        // Consume this approval even if the disk read or validation fails.
        self.batch.id += 1;
        let id = self.batch.id;
        self.batch.checking = true;
        self.preview_rows();
        self.status("Checking files…");
        let (bus, root) = (self.bus.clone(), self.root.clone());
        thread::spawn(move || {
            let result = targets
                .into_iter()
                .map(|(i, path)| {
                    if !path.starts_with(&root)
                        || dunce::canonicalize(&path).as_ref().ok() != Some(&path)
                    {
                        return Err(format!("Path changed · {}", path.display()));
                    }
                    workspace::read(&path).map(|raw| (i, raw))
                })
                .collect();
            bus.post(Message::Checked(id, result));
        });
        Ok(())
    }

    pub(super) fn checked_files(&mut self, id: u64, result: Result<Vec<(usize, String)>, String>) {
        if self.batch.id != id || !self.batch.checking {
            return;
        }
        self.batch.checking = false;
        if let Err(error) = result.and_then(|files| self.commit_files(files)) {
            self.preview_rows();
            self.status(error);
        }
    }

    fn commit_files(&mut self, files: Vec<(usize, String)>) -> Result<(), String> {
        if self.files.busy
            || self.git_writing()
            || self.quit
            || !self.ui.palette.get_untracked().is_empty()
        {
            return Err("Workspace busy. Review the preview again".into());
        }
        // No mutation of live tabs until every target, including the final one,
        // agrees with its preview and would still fit after restoring CRLF/BOM.
        if files.is_empty()
            || !self
                .batch
                .included()
                .map(|(i, _)| i)
                .eq(files.iter().map(|(i, _)| *i))
        {
            return Err("Replacement selection changed. Preview again".into());
        }
        let mut changes = Vec::new();
        let mut seen = HashSet::new();
        for (idx, raw) in files {
            let file = &self.batch.files[idx];
            let mut scratch = Tabs::default();
            let key = if cfg!(windows) {
                file.path.as_os_str().to_ascii_lowercase()
            } else {
                file.path.as_os_str().to_owned()
            };
            if !seen.insert(key) {
                return Err("Ambiguous paths in replacement".into());
            }
            let open = self
                .tabs
                .find_path(&file.path)
                .and_then(|id| self.tabs.docs.iter().find(|d| d.id == id));
            let baseline = if let Some(doc) = open {
                if doc.original() != raw || doc.text != file.before {
                    return Err(stale(&file.path));
                }
                doc.disk_text()
            } else {
                raw.clone()
            };
            scratch.open(file.path.clone(), baseline);
            if scratch.current().unwrap().text != file.before {
                return Err(stale(&file.path));
            }
            let after = self.batch.after(idx);
            let (range, insert) = changed_region(&file.before, after);
            let caret = range.start;
            let mut editor = Editor::default();
            editor.replace_and_select(
                &mut scratch.docs[0],
                range.clone(),
                insert.clone(),
                caret..caret,
            );
            if scratch.docs[0].text != after
                || after.contains('\0')
                || scratch.docs[0].disk_text().len() as u64 > workspace::MAX_BYTES
            {
                return Err(format!(
                    "Cannot save the replacement within the editor limits · {}",
                    file.path.display()
                ));
            }
            changes.push((file.path.clone(), raw, range, insert));
        }
        let count = changes.len();
        let mut first = None;
        let prior = self.tabs.active;
        for (path, raw, range, insert) in changes {
            let id = self.open_buffer(path, raw);
            first.get_or_insert(id);
            let doc = self.tabs.docs.iter_mut().find(|d| d.id == id).unwrap();
            let pos = range.start;
            self.editors
                .entry(id)
                .or_default()
                .replace_and_select(doc, range, insert, pos..pos);
        }
        if let Some(id) = prior
            .filter(|&id| {
                self.batch
                    .included()
                    .any(|(_, f)| self.tabs.find_path(&f.path) == Some(id))
            })
            .or(first)
        {
            self.tabs.select(id);
        }
        self.track_points();
        self.show(None);
        self.search_version += 1;
        self.search();
        self.status(format!(
            "Replaced in {} · Unsaved · Undo per file",
            file_label(count)
        ));
        Ok(())
    }
}

fn snippet(value: &str) -> String {
    if value.is_empty() {
        return "∅".into();
    }
    let mut chars = value.chars();
    let mut result: String = chars
        .by_ref()
        .take(8)
        .map(|ch| match ch {
            '\n' => '↵',
            '\t' => '⇥',
            ' ' => '·',
            ch if ch.is_control() => '�',
            ch => ch,
        })
        .collect();
    if chars.next().is_some() {
        result.push('…');
    }
    result
}

fn match_label(count: usize) -> String {
    if count == 1 {
        "1 match".into()
    } else {
        format!("{count} matches")
    }
}

fn file_label(count: usize) -> String {
    if count == 1 {
        "1 file".into()
    } else {
        format!("{count} files")
    }
}

fn stale(path: &Path) -> String {
    format!(
        "{} changed · Nothing applied. Preview again",
        path.display()
    )
}

fn changed_region(before: &str, after: &str) -> (std::ops::Range<usize>, String) {
    let start: usize = before
        .chars()
        .zip(after.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let suffix: usize = before[start..]
        .chars()
        .rev()
        .zip(after[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    (
        start..before.len() - suffix,
        after[start..after.len() - suffix].to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };

    fn wait(app: &mut App, condition: impl Fn(&App) -> bool) {
        let start = Instant::now();
        while !condition(app) {
            app.poll();
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "{}",
                app.ui.status.get_untracked()
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn preview(app: &mut App) {
        app.cmd("replaceFiles").unwrap();
        app.act(Action::Search("foo".into())).unwrap();
        app.search_field(Focus::SearchReplace, "变🦀".into());
        app.cmd("previewFiles").unwrap();
        wait(app, |a| a.diff_open());
    }

    fn approve(app: &mut App) {
        app.cmd("applyFiles").unwrap();
        assert_eq!(app.choice, 0);
        app.finish_review(app.review_id, true).unwrap();
        wait(app, |a| !a.batch.checking);
    }

    #[test]
    fn controlled_inputs_accept_edits_before_the_workbench_queue_drains() {
        use glory::render::{Event, Props};
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1000, 680, 1.).unwrap();
        let mut app = create(&win, dir.path());
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        app.cmd("search").unwrap();
        settle();
        let node = app.ui.search_node.get_untracked().unwrap();
        for text in ["1", "12", "125", "1猫25"] {
            let Props::Input(props) = win
                .app()
                .tree()
                .node(node)
                .unwrap()
                .descriptor
                .view()
                .props
                .clone()
            else {
                panic!("missing search input")
            };
            win.app()
                .dispatch(
                    node,
                    Event::ValueChanged {
                        value: text.into(),
                        revision: props.revision,
                        composing: false,
                    },
                )
                .unwrap();
            settle();
            assert_eq!(app.ui.query.get_untracked(), text);
        }
        app.poll();
        assert_eq!(app.ui.query.get_untracked(), "1猫25");
    }

    #[test]
    fn native_search_fields_have_separate_bounds_and_follow_tab_order() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1000, 680, 1.).unwrap();
        let mut app = create(&win, dir.path());
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        app.cmd("replaceFiles").unwrap();
        app.cmd("searchScope").unwrap();
        settle();
        let ui = app.ui.batch;
        let mut end = 0.;
        app.focus(Focus::Search);
        for (field, node) in [
            (Focus::Search, app.ui.search_node),
            (Focus::Include, ui.include_node),
            (Focus::Exclude, ui.exclude_node),
            (Focus::SearchReplace, ui.replace_node),
        ] {
            assert_eq!(app.focus, field);
            let (tx, rx) = mpsc::channel();
            app.scope
                .request(
                    Query::Bounds(node.get_untracked().unwrap()),
                    move |response| {
                        if let Ok(QueryValue::Bounds(r)) = response {
                            let _ = tx.send(r);
                        }
                    },
                )
                .unwrap();
            settle();
            let bounds = rx.try_recv().unwrap();
            assert!(
                bounds.width > 150. && bounds.height >= 24. && bounds.y >= end,
                "{field:?} {bounds:?}"
            );
            end = bounds.y + bounds.height;
            app.search_tab(false);
        }
        assert_eq!(app.focus, Focus::Search);
        app.search_tab(true);
        assert_eq!(app.focus, Focus::SearchReplace);
    }

    #[test]
    fn selected_files_apply_to_dirty_and_closed_tabs_with_undo_and_no_disk_writes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let a = root.join("a.txt");
        let b = root.join("b.txt");
        let c = root.join("c.txt");
        fs::write(&a, "old").unwrap();
        fs::write(&b, "\u{feff}foo\r\nfoo\r\n").unwrap();
        fs::write(&c, "foo").unwrap();
        fs::write(root.join("ignored.md"), "foo").unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1000, 680, 1.).unwrap();
        let mut app = create(&win, &root);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        app.open(a.clone(), None).unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "foo ");
        app.edited();
        app.cmd("searchScope").unwrap();
        app.search_field(Focus::Include, "*.txt".into());
        preview(&mut app);
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert_eq!(app.batch.files.len(), 3);
        let pos = app.batch.files.iter().position(|f| f.path == c).unwrap();
        app.act(Action::PreviewRow(app.batch.id, pos, true))
            .unwrap();
        assert_eq!(app.ui.batch.apply.get_untracked(), "Apply (2)…");
        app.cmd("applyFiles").unwrap();
        app.finish_review(app.review_id, false).unwrap();
        assert_eq!(app.tabs.docs.len(), 1);
        approve(&mut app);
        assert_eq!(app.tabs.docs.len(), 2, "{}", app.ui.status.get_untracked());
        assert_eq!(app.tabs.current().unwrap().text, "变🦀 old");
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "foo old");
        app.open(b.clone(), None).unwrap();
        assert_eq!(
            app.tabs.current().unwrap().disk_text(),
            "\u{feff}变🦀\r\n变🦀\r\n"
        );
        app.cmd("undo").unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        assert_eq!(fs::read_to_string(a).unwrap(), "old");
        assert_eq!(fs::read_to_string(b).unwrap(), "\u{feff}foo\r\nfoo\r\n");
    }

    #[test]
    fn last_file_changed_on_disk_rejects_whole_batch_and_old_rows_expire() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt"] {
            fs::write(dir.path().join(name), "foo").unwrap();
        }
        let win = WindowApp::new();
        let mut app = create(&win, &dunce::canonicalize(dir.path()).unwrap());
        preview(&mut app);
        let id = app.batch.id;
        fs::write(&app.batch.files[1].path, "outside").unwrap();
        approve(&mut app);
        assert!(app.tabs.docs.is_empty());
        assert!(app.ui.status.get_untracked().contains("Nothing applied"));
        app.search_field(Focus::Exclude, "a.txt".into());
        app.act(Action::PreviewRow(id, 0, true)).unwrap();
        assert!(!app.batch.active());
        assert!(!app.diff_open());
        assert!(app.check_replacements(id).is_err());
    }

    #[test]
    fn match_diff_selection_and_confirmation_share_the_same_frozen_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("一.txt");
        let raw = "\u{feff}foo foo\r\nfoo\r\n";
        fs::write(&path, raw).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        preview(&mut app);
        let old = app.batch.id;
        app.act(Action::PreviewMatch(old, 0, 1, false)).unwrap();
        wait(&mut app, |a| {
            a.diff_open() && a.ui.scm.title.get_untracked().starts_with("Match")
        });
        assert!(
            app.ui
                .scm
                .lines
                .get_untracked()
                .iter()
                .any(|line| line.text.ends_with("+foo 变🦀"))
        );
        assert_eq!(app.batch.count(0), 3);
        app.act(Action::PreviewMatch(old, 0, 1, true)).unwrap();
        wait(&mut app, |a| {
            a.diff_open() && a.ui.scm.title.get_untracked().ends_with("2/3")
        });
        assert!(
            app.ui
                .scm
                .lines
                .get_untracked()
                .iter()
                .any(|line| line.text.ends_with("+变🦀 foo"))
        );
        assert_eq!(app.batch.after(0), "变🦀 foo\n变🦀\n");
        assert_eq!(app.ui.batch.files.get_untracked()[0].icon, "partial-open");
        app.act(Action::PreviewRow(old, 0, true)).unwrap();
        app.act(Action::PreviewMatch(old, 0, 1, true)).unwrap();
        assert_eq!(app.batch.count(0), 2);
        assert!(app.check_replacements(old).is_err());

        app.cmd("applyFiles").unwrap();
        let body = app.ui.review.get_untracked();
        assert!(
            body.contains("2 matches in 1 file") && body.contains("2 of 3"),
            "{body}"
        );
        // Simulate an in-flight selection update crossing a queued approval.
        app.preview_match(app.batch.id, 0, 2, true).unwrap();
        assert!(app.finish_review(app.review_id, true).is_err());
        assert!(app.tabs.docs.is_empty());
        approve(&mut app);
        assert_eq!(
            app.tabs.current().unwrap().disk_text(),
            "\u{feff}变🦀 foo\r\nfoo\r\n"
        );
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().disk_text(), raw);
        assert_eq!(fs::read_to_string(path).unwrap(), raw);
    }

    #[test]
    fn paged_native_rows_retain_original_match_indices_and_reject_hidden_hits() {
        use glory::render::Event;
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        fs::write(root.join("many.txt"), "foo\n".repeat(MATCH_PAGE + 2)).unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(900, 640, 1.).unwrap();
        let mut app = create(&win, &root);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let click = |name: &str, app: &mut App| {
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let node = {
                let tree = win.app().tree();
                let mut pending = tree.roots().to_vec();
                loop {
                    let id = pending
                        .pop()
                        .unwrap_or_else(|| panic!("Missing button: {name}"));
                    let item = tree.node(id).unwrap();
                    if item.descriptor.view().name.as_deref() == Some(name) {
                        break id;
                    }
                    pending.extend_from_slice(&item.children);
                }
            };
            win.app().dispatch(node, Event::Activate).unwrap();
            app.poll();
        };
        preview(&mut app);
        assert_eq!(app.ui.batch.files.get_untracked().len(), MATCH_PAGE + 2);
        click("Next matches", &mut app);
        let page = app.batch.id;
        assert_eq!(app.batch.pages.get(&0), Some(&MATCH_PAGE));
        app.act(Action::PreviewMatch(page, 0, 0, true)).unwrap();
        assert!(app.batch.enabled(0, 0));
        click(
            &format!("Include {}:1   foo → 变🦀", MATCH_PAGE + 1),
            &mut app,
        );
        assert!(!app.batch.enabled(0, MATCH_PAGE));
        assert_eq!(app.batch.count(0), MATCH_PAGE + 1);
        app.act(Action::PreviewPage(page, 0, 0)).unwrap();
        assert_eq!(app.batch.pages.get(&0), Some(&MATCH_PAGE));
        click("Previous matches", &mut app);
        click("Collapse matches in many.txt", &mut app);
        assert_eq!(app.ui.batch.files.get_untracked().len(), 1);
        app.act(Action::PreviewMatch(app.batch.id, 0, 0, true))
            .unwrap();
        assert!(app.batch.enabled(0, 0));
        click("Expand matches in many.txt", &mut app);
        click("Include many.txt", &mut app);
        assert_eq!(app.batch.count(0), MATCH_PAGE + 2);
        click("Include many.txt", &mut app);
        assert!(app.ui.batch.apply.get_untracked().is_empty());
        assert!(app.cmd("applyFiles").is_err());
        click("Include 1:1   foo → 变🦀", &mut app);
        approve(&mut app);
        assert_eq!(
            app.tabs.current().unwrap().text,
            format!("变🦀\n{}", "foo\n".repeat(MATCH_PAGE + 1))
        );
    }

    #[test]
    fn subset_preserves_capture_expansion_and_zero_width_edits() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        fs::write(root.join("a.txt"), "伊12\n猫34\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("replaceFiles").unwrap();
        set(
            app.ui.search_options,
            workspace::Options {
                regex: true,
                ..Default::default()
            },
        );
        app.act(Action::Search(r"^|(\d+)".into())).unwrap();
        app.search_field(Focus::SearchReplace, "[$1]".into());
        app.cmd("previewFiles").unwrap();
        wait(&mut app, |a| a.diff_open());
        assert_eq!(app.batch.files[0].changes[0].before, 0..0);
        app.act(Action::PreviewMatch(app.batch.id, 0, 1, true))
            .unwrap();
        app.act(Action::PreviewMatch(app.batch.id, 0, 2, true))
            .unwrap();
        approve(&mut app);
        assert_eq!(app.tabs.current().unwrap().text, "[]伊12\n猫[34]\n[]");
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "伊12\n猫34\n");
    }

    #[test]
    fn editor_change_after_preview_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(dir.path()).unwrap();
        let path = root.join("a.txt");
        fs::write(&path, "foo").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(path, None).unwrap();
        preview(&mut app);
        app.cmd("closeDiff").unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "extra ");
        app.edited();
        approve(&mut app);
        assert_eq!(app.tabs.current().unwrap().text, "extra foo");
        assert!(app.ui.status.get_untracked().contains("Nothing applied"));
    }
}
