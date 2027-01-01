//! Explorer commands, independent of symbol rename and unsaved buffer creation.
use super::*;
use workspace::ops::{Kind, Operation};

#[path = "explorer_drop.rs"]
mod drop_files;
#[path = "explorer_history.rs"]
mod history;
#[path = "explorer_selection.rs"]
mod selection;
pub(super) use history::Completed;
#[cfg(test)]
#[path = "explorer_history_tests.rs"]
mod history_tests;
#[cfg(test)]
#[path = "explorer_selection_tests.rs"]
mod selection_tests;

#[derive(Default)]
pub(super) struct Explorer {
    history: history::History,
    selection: workspace::selection::Selection,
    revealed: Option<u64>,
    rows: Vec<workspace::selection::Row>,
    menu: Vec<(PathBuf, Option<bool>)>,
    serial: u64,
    from_tree: bool,
    source: Option<PathBuf>,
    terminal_kind: TerminalKind,
    source_is_dir: Option<bool>,
    pub(super) busy: bool,
}

// These preferences control the context menus only. Explicit palette
// commands have their own resource selection in the application.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum TerminalKind {
    #[default]
    Integrated,
    External,
    Both,
}

impl TerminalKind {
    fn load(root: &Path, key: &str) -> Self {
        let Ok(settings) = devet_config::settings::load(root) else {
            return Self::Integrated;
        };
        match settings.get(key).and_then(|v| v.as_str()) {
            Some("both") => Self::Both,
            Some("external") => Self::External,
            _ => Self::Integrated,
        }
    }

    fn explorer(root: &Path) -> Self {
        Self::load(root, "terminal.explorerKind")
    }

    pub(super) fn repositories(root: &Path) -> Self {
        Self::load(root, "terminal.sourceControlRepositoriesKind")
    }

    pub(super) fn allows(self, integrated: bool) -> bool {
        self == Self::Both || integrated == (self == Self::Integrated)
    }
}

pub(super) const INTEGRATED: (&str, &str, &str) = (
    "openInIntegratedTerminal",
    "Open in Integrated Terminal",
    "terminal",
);
pub(super) const EXTERNAL: (&str, &str, &str) = (
    "openInTerminal",
    "Open in External Terminal",
    "term-to-window",
);

fn resource_is_dir(path: &Path) -> Option<bool> {
    let metadata = path.metadata().ok()?;
    (metadata.is_file() || metadata.is_dir()).then_some(metadata.is_dir())
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub enum FileAction {
    Click(PathBuf, bool, bool),
    Key(&'static str, bool, bool),
    Batch(String, u64),
    Menu(PathBuf),
    Request(String, PathBuf),
    Submit(Kind, Option<PathBuf>, String),
}

pub(super) enum FileReview {
    Change(history::ReviewChange),
    Trash(Operation),
    Buffer {
        id: u64,
        revision: u64,
        path: PathBuf,
        restore: bool,
    },
}

const MENU: &[(&str, &str, &str)] = &[
    ("fileNew", "New File…", "new"),
    ("fileFolder", "New Folder…", "folder-new"),
    INTEGRATED,
    EXTERNAL,
    ("fileRename", "Rename or Move…", "rename"),
    ("fileCopy", "Duplicate…", "files"),
    ("selectForCompare", "Select for Compare", "file"),
    ("compareFiles", "Compare with Selected", "files"),
    ("compareSelected", "Compare Selected", "files"),
    ("filesExplorer.findInFolder", "Find in Folder…", "search"),
    ("fileCopyPath", "Copy Path", "file"),
    ("fileCopyRelative", "Copy Relative Path", "file"),
    ("list.selectAll", "Select All in Folder", "files"),
    ("fileRevert", "Revert to Last Saved Version…", "back"),
    ("fileRecreate", "Restore Missing File…", "save"),
    ("fileTrash", "Move to Trash…", "trash"),
    ("explorer.undo", "Undo File Operation", "back"),
    ("explorer.redo", "Redo File Operation", "forward"),
];

fn relocated(path: &Path, from: &Path, to: &Path) -> PathBuf {
    match path.strip_prefix(from) {
        Ok(rel) if rel.as_os_str().is_empty() => to.to_owned(),
        Ok(rel) => to.join(rel),
        Err(_) => path.to_owned(),
    }
}
impl App {
    pub(super) fn file_choices(&mut self) -> bool {
        let mode = self.ui.palette.get_untracked();
        let query = self.ui.filter.get_untracked();
        let src = &self.files.source;
        let mut rows = if mode == "fileActions" {
            let Some(path) = src.as_ref() else {
                return false;
            };
            let batch = self.files.menu.len() > 1;
            let file = path != &self.root;
            let opened = self.tabs.find_path(path).is_some();
            let missing = opened && !path.exists();
            let needle = query.to_lowercase();
            MENU.iter()
                .filter(|(id, label, _)| {
                    label.to_lowercase().contains(&needle)
                        && (!batch || selection::batch_command(id))
                        && match *id {
                            "openInIntegratedTerminal" | "openInTerminal" => {
                                self.files.source_is_dir.is_some()
                                    && self.files.terminal_kind.allows(*id == INTEGRATED.0)
                            }
                            "compareSelected" => {
                                self.files.menu.len() == 2
                                    && self.files.menu.iter().all(|(_, dir)| *dir == Some(false))
                            }
                            "selectForCompare" => self.files.source_is_dir == Some(false),
                            "compareFiles" => {
                                self.files.source_is_dir == Some(false)
                                    && self.compare_source.as_ref().is_some_and(|p| p != path)
                            }
                            "filesExplorer.findInFolder" => {
                                self.files.menu.iter().any(|(_, dir)| *dir == Some(true))
                            }
                            "explorer.undo" | "explorer.redo" => {
                                !self.files.busy
                                    && self.files.history.available(*id == "explorer.redo")
                            }
                            "fileRevert" => opened && !missing,
                            "fileRecreate" => missing,
                            "fileTrash" | "fileCopy" | "fileRename" => file && !missing,
                            "fileCopyRelative" => file,
                            "list.selectAll" => self.files.from_tree,
                            _ => true,
                        }
                })
                .map(|(id, label, icon)| Item {
                    label: (*label).into(),
                    detail: if batch {
                        format!("{} selected", self.files.menu.len())
                    } else {
                        name(path)
                    },
                    icon: (*icon).into(),
                    depth: 0,
                    active: false,
                    action: Action::File(if batch {
                        FileAction::Batch((*id).into(), self.files.serial)
                    } else {
                        FileAction::Request((*id).into(), path.clone())
                    }),
                })
                .collect::<Vec<_>>()
        } else {
            let (kind, label, icon) = match mode.as_str() {
                "fileNew" => (Kind::File, "Create file", "new"),
                "fileFolder" => (Kind::Folder, "Create folder", "folder-new"),
                "fileCopy" => (Kind::Copy, "Duplicate", "files"),
                "fileRename" => (Kind::Move, "Rename or move", "rename"),
                _ => return false,
            };
            let detail = match workspace::ops::destination(&self.root, &query) {
                Ok(path) => relative(&self.root, &path),
                Err(_) if query.is_empty() || query.ends_with(['/', '\\']) => "Enter a name".into(),
                Err(e) => e,
            };
            vec![Item {
                label: label.into(),
                detail,
                icon: icon.into(),
                depth: 0,
                active: false,
                action: Action::File(FileAction::Submit(kind, src.clone(), query.clone())),
            }]
        };
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        true
    }

    // Run before the standard action dispatcher dismisses the picker.
    pub(super) fn validate_terminal_file_action(&self, action: &Action) -> Result<(), String> {
        let valid = match action {
            Action::File(FileAction::Request(_, path)) => {
                self.files.menu.len() == 1 && self.files.source.as_ref() == Some(path)
            }
            Action::File(FileAction::Batch(_, serial)) => {
                self.files.serial == *serial && self.files.menu.len() > 1
            }
            _ => return Ok(()),
        };
        if !valid
            || self.ui.palette.get_untracked() != "fileActions"
            || !self
                .ui
                .choices
                .with_untracked(|rows| rows.iter().any(|row| &row.action == action))
        {
            return Err("File actions changed. Choose the file or folder again.".into());
        }
        Ok(())
    }

    pub(super) fn file_action(&mut self, action: FileAction) -> Result<(), String> {
        match action {
            FileAction::Click(path, toggle, range) => self.tree_click(path, toggle, range),
            FileAction::Key(key, toggle, range) => self.tree_key(key, toggle, range),
            FileAction::Batch(cmd, serial) => self.tree_batch(&cmd, serial),
            FileAction::Menu(path) => self.tree_menu(path),
            FileAction::Request(cmd, path) if cmd == "list.selectAll" => {
                if self.files.selection.focused() != Some(&path) || self.panel != "explorer" {
                    return Err("Select a visible file or folder first".into());
                }
                self.focus(Focus::Explorer);
                self.tree_key("all", false, false)
            }
            FileAction::Request(cmd, _)
                if matches!(cmd.as_str(), "explorer.undo" | "explorer.redo") =>
            {
                self.explorer_history(cmd == "explorer.redo")
            }
            FileAction::Request(cmd, path) => self.file_command(&cmd, Some(path)),
            FileAction::Submit(kind, source, target) => {
                let op = Operation::prepare(&self.root, kind, source.as_deref(), &target);
                match op.and_then(|op| self.run_operation(op)) {
                    Ok(()) => Ok(()),
                    Err(e) => {
                        let mode = match kind {
                            Kind::File => "fileNew",
                            Kind::Folder => "fileFolder",
                            Kind::Copy => "fileCopy",
                            Kind::Move => "fileRename",
                            Kind::Trash => return Err(e),
                        };
                        self.file_prompt(mode, source, target);
                        Err(e)
                    }
                }
            }
        }
    }
    fn file_prompt(&mut self, mode: &str, source: Option<PathBuf>, prefill: String) {
        self.hide_suggestions();
        self.files.source = source;
        self.choice = 0;
        set(self.ui.palette, mode.into());
        set(self.ui.filter, prefill);
        self.file_choices();
        self.focus(Focus::Palette);
    }
    fn resource_command(&mut self, cmd: &str, paths: Vec<PathBuf>) -> Result<(), String> {
        match cmd {
            "filesExplorer.findInFolder" => self.find_in_folders(paths),
            _ => self.compare_files(cmd, paths),
        }
    }

    pub(super) fn file_command(
        &mut self,
        cmd: &str,
        context: Option<PathBuf>,
    ) -> Result<(), String> {
        let current = self.tabs.current().and_then(|d| d.path.clone());
        let resources = if context.is_none()
            && matches!(
                cmd,
                "fileActions"
                    | "fileCopyPath"
                    | "fileCopyRelative"
                    | "compareSelected"
                    | "selectForCompare"
                    | "compareFiles"
                    | "filesExplorer.findInFolder"
            ) {
            self.tree_context()
        } else {
            Vec::new()
        };
        let path = context
            .clone()
            .or_else(|| resources.first().cloned())
            .or(current)
            .unwrap_or_else(|| self.root.clone());
        if matches!(cmd, "fileCopyPath" | "fileCopyRelative") {
            let paths = if resources.is_empty() {
                vec![path]
            } else {
                resources
            };
            return self.copy_tree_paths(paths, cmd == "fileCopyRelative");
        }
        if !path.starts_with(&self.root) && !matches!(cmd, "fileNew" | "fileFolder") {
            return Err("Choose a path in this workspace".into());
        }
        if matches!(
            cmd,
            "compareSelected" | "selectForCompare" | "compareFiles" | "filesExplorer.findInFolder"
        ) {
            if context.is_some()
                && (self.files.source_is_dir.is_none()
                    || resource_is_dir(&path) != self.files.source_is_dir)
            {
                return Err("File type changed. Open file actions again.".into());
            }
            let paths = if resources.is_empty() {
                vec![path]
            } else {
                resources
            };
            return self.resource_command(cmd, paths);
        }
        let rel = relative(&self.root, &path);
        match cmd {
            "fileActions" => {
                self.snapshot_menu(&path);
                self.files.terminal_kind = TerminalKind::explorer(&self.root);
                self.files.source_is_dir = resource_is_dir(&path);
                self.file_prompt(cmd, Some(path), String::new());
            }
            "openInIntegratedTerminal" | "openInTerminal" => {
                let integrated = cmd == INTEGRATED.0;
                if self.files.source.as_ref() != Some(&path)
                    || self.files.source_is_dir.is_none()
                    || self.files.source_is_dir != resource_is_dir(&path)
                    || !self.files.terminal_kind.allows(integrated)
                    || !TerminalKind::explorer(&self.root).allows(integrated)
                {
                    return Err("Terminal options or file changed. Open file actions again.".into());
                }
                if !dunce::canonicalize(&path).is_ok_and(|p| p.starts_with(&self.root)) {
                    return Err("Choose a file or folder in this workspace".into());
                }
                return self.open_resource_terminals(vec![path], integrated);
            }
            "fileNew" | "fileFolder" => {
                let folder = context
                    .as_deref()
                    .and_then(|p| if p.is_dir() { Some(p) } else { p.parent() })
                    .unwrap_or(&self.root);
                let prefill = if folder == self.root {
                    String::new()
                } else {
                    format!("{}/", relative(&self.root, folder))
                };
                self.file_prompt(cmd, None, prefill);
            }
            "fileRename" | "fileCopy" => {
                if path == self.root {
                    return Err("Select a file or subfolder".into());
                }
                let prefill = if cmd == "fileCopy" {
                    let parent = path.parent().unwrap();
                    let file = name(&path);
                    let (stem, ext) = if path.is_dir() {
                        (file.as_str(), String::new())
                    } else {
                        let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(&file);
                        (stem, file[stem.len()..].to_owned())
                    };
                    relative(&self.root, &parent.join(format!("{stem} copy{ext}")))
                } else {
                    rel
                };
                self.file_prompt(cmd, Some(path), prefill);
            }
            "fileTrash" => {
                self.trash_preflight(&path)?;
                let op = Operation::prepare(&self.root, Kind::Trash, Some(&path), "")?;
                let what = if op.directory {
                    "this folder and all its contents"
                } else {
                    "this file"
                };
                self.review(
                    Review::Files(FileReview::Trash(op)),
                    "Move to Trash",
                    format!("Move {what} to the system Trash?\n\n{}", path.display()),
                );
            }
            "fileRevert" | "fileRecreate" => {
                let id = self.tabs.find_path(&path).ok_or("Open the file first")?;
                let d = self.tabs.docs.iter().find(|d| d.id == id).unwrap();
                let restore = cmd == "fileRecreate";
                if restore != !path.try_exists().map_err(|e| e.to_string())? {
                    return Err(if restore {
                        "The file already exists"
                    } else {
                        "File missing · use Restore Missing File"
                    }
                    .into());
                }
                let (title, description) = if restore {
                    (
                        "Restore File",
                        "Create this missing file from the open buffer?",
                    )
                } else {
                    (
                        "Revert File",
                        "Discard local edits and undo history, and reload from disk?",
                    )
                };
                self.review(
                    Review::Files(FileReview::Buffer {
                        id,
                        revision: d.revision,
                        path,
                        restore,
                    }),
                    title,
                    format!("{description}\n\n{rel}"),
                );
            }
            _ => return Err("Unknown Explorer command".into()),
        }
        Ok(())
    }
    fn trash_preflight(&self, path: &Path) -> Result<(), String> {
        if self
            .tabs
            .docs
            .iter()
            .any(|d| d.dirty() && d.path.as_deref().is_some_and(|p| p.starts_with(path)))
        {
            return Err("Save or close modified files before moving them to Trash".into());
        }
        Ok(())
    }
    pub(super) fn review_file(&mut self, op: FileReview) -> Result<(), String> {
        if self.files.busy || self.git_writing() {
            return Err("Workspace busy".into());
        }
        match op {
            FileReview::Change(change) => self.apply_explorer_review(change),
            FileReview::Trash(operation) => self.run_operation(operation),
            FileReview::Buffer {
                id,
                revision,
                path,
                restore,
            } => {
                let doc = self
                    .tabs
                    .docs
                    .iter()
                    .find(|d| {
                        d.id == id && d.revision == revision && d.path.as_ref() == Some(&path)
                    })
                    .ok_or("Buffer changed · review again")?;
                if restore {
                    let check = Operation::prepare(
                        &self.root,
                        Kind::File,
                        None,
                        &relative(&self.root, &path),
                    )?;
                    if check.target.as_ref() != Some(&path) {
                        return Err("Restore target changed".into());
                    }
                    let written = doc.disk_text();
                    workspace::save(&path, &written, None)?;
                    self.record_local_save(&path, written);
                    self.tabs.saved(id, path);
                    self.did_save(id);
                } else {
                    self.replace_disk_content(id, &workspace::read(&path)?);
                }
                self.disk.saved(id);
                self.show(None);
                self.refresh();
                self.status(if restore {
                    "File restored"
                } else {
                    "Reverted to disk"
                });
                Ok(())
            }
        }
    }

    fn apply_file_change(&mut self, op: &Operation) -> bool {
        let kept = if matches!(op.kind, Kind::Move | Kind::Trash) {
            self.relocate_resources(op.source.as_deref().unwrap(), op.target.as_deref())
        } else {
            false
        };
        if let Some(target) = &op.target {
            self.expand_resource(target, op.directory);
        }
        kept
    }
    fn relocate_resources(&mut self, from: &Path, to: Option<&Path>) -> bool {
        self.forget_disk_move(from);
        let mut kept = false;
        if let Some(target) = to {
            self.files.selection.move_item(from, target);
        }
        if let Some(source) = &self.compare_source
            && source.starts_with(from)
        {
            self.compare_source = to.map(|dest| relocated(source, from, dest));
        }
        self.relocate_points(from, to);
        self.relocate_history(from, to);
        let mut close = vec![];
        for d in &mut self.tabs.docs {
            let Some(path) = d.path.as_deref().filter(|p| p.starts_with(from)) else {
                continue;
            };
            if let Some(target) = to {
                d.set_path(relocated(path, from, target));
            } else if d.dirty() {
                kept = true;
            } else {
                close.push(d.id);
            }
        }
        for id in close {
            if self.panes.other == Some(id) {
                self.join_panes();
            }
            self.tabs.close(id);
            self.editors.remove(&id);
            self.disk.saved(id);
        }
        self.expanded = std::mem::take(&mut self.expanded)
            .into_iter()
            .filter_map(|p| {
                if !p.starts_with(from) {
                    return Some(p);
                }
                to.map(|target| relocated(&p, from, target))
            })
            .collect();
        if let Some(target) = to {
            self.move_local_history(from, target);
        }
        kept
    }
    fn expand_resource(&mut self, target: &Path, directory: bool) {
        self.expanded.extend(
            target
                .ancestors()
                .skip(usize::from(!directory))
                .take_while(|p| p.starts_with(&self.root))
                .map(Path::to_owned),
        );
    }

    /// Watcher has verified the object identities. Validate the complete
    /// remapping before mutating any resource associated with an open tab.
    pub(super) fn external_move(&mut self, from: &Path, to: &Path, directory: bool) -> bool {
        if self.files.busy
            || self.git_writing()
            || from == to
            || !from.starts_with(&self.root)
            || from == self.root
            || to == self.root
            || to.starts_with(from)
            || from.starts_with(to)
            || workspace::ops::check_resource(&self.root, to).is_err()
            || resource_is_dir(to) != Some(directory)
        {
            return false;
        }
        let mut moved = false;
        for doc in &self.tabs.docs {
            let Some(path) = doc.path.as_deref().filter(|p| p.starts_with(from)) else {
                continue;
            };
            let target = relocated(path, from, to);
            if self.tabs.find_path(&target).is_some_and(|id| id != doc.id)
                || workspace::ops::check_resource(&self.root, &target).is_err()
                || resource_is_dir(&target) != Some(false)
            {
                return false;
            }
            moved = true;
        }
        let reveal = self
            .files
            .selection
            .focused()
            .is_some_and(|p| p.starts_with(from));
        self.relocate_resources(from, Some(to));
        if moved || reveal {
            self.expand_resource(to, directory);
        }
        self.search_version += 1;
        self.comparison += 1;
        if moved {
            self.sync_disk_paths();
            self.sync_documents();
            self.mark_active();
            self.labels();
            self.hide_suggestions();
            self.render(false);
        }
        self.tree();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        time::{Duration, Instant},
    };
    pub(super) fn wait(app: &mut App) {
        let start = Instant::now();
        while app.files.busy {
            app.poll();
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{}",
                app.ui.status.get_untracked()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
    #[test]
    fn terminal_menu_filters_independently_and_checks_the_rendered_resource() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        let config = root.join(".vscode");
        fs::create_dir_all(&config).unwrap();
        let config = config.join("settings.json");
        let file = root.join("file.rs");
        fs::write(&file, "").unwrap();
        let terminal_rows = |app: &mut App, path: &Path| {
            app.act(Action::File(FileAction::Menu(path.to_owned())))
                .unwrap();
            app.act(Action::Filter("terMINal".into())).unwrap();
            app.ui.choices.get_untracked()
        };
        let rows = terminal_rows(&mut app, &file);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, INTEGRATED.1);
        app.validate_terminal_file_action(&rows[0].action).unwrap();
        fs::write(
            &config,
            r#"{
                // Ignore unrelated and nested preferences
                "terminal.sourceControlRepositoriesKind": "external",
                "nested": { "terminal.explorerKind": "integrated" },
                "terminal.explorerKind": "both",
            }"#,
        )
        .unwrap();
        let rows = terminal_rows(&mut app, &root);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1].label, EXTERNAL.1);
        assert!(
            matches!(&rows[1].action, Action::File(FileAction::Request(cmd, path))
            if cmd == EXTERNAL.0 && path == &root)
        );
        let stale = rows[1].action.clone();
        let current = terminal_rows(&mut app, &file);
        assert!(app.act(stale).is_err());
        assert_eq!(app.ui.palette.get_untracked(), "fileActions");
        fs::write(&config, r#"{"terminal.explorerKind":"external"}"#).unwrap();
        assert!(app.act(current[0].action.clone()).is_err());
        let rows = terminal_rows(&mut app, &file);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, EXTERNAL.1);
        app.act(Action::Cmd("dismiss".into())).unwrap();
        assert!(app.act(rows[0].action.clone()).is_err());
        fs::write(&config, r#"{"terminal.explorerKind":false}"#).unwrap();
        let rows = terminal_rows(&mut app, &file);
        assert_eq!(rows[0].label, INTEGRATED.1);
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        assert!(app.act(rows[0].action.clone()).is_err());
        assert!(terminal_rows(&mut app, &root.join("missing")).is_empty());
    }

    #[test]
    fn move_folder_preserves_dirty_tab_history_and_breakpoint() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let from = root.join("before");
        let to = root.join("after");
        fs::create_dir(&from).unwrap();
        fs::write(from.join("file.rs"), "first\nsecond").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(from.join("file.rs"), Some((2, 1))).unwrap();
        app.cmd("debugBreak").unwrap();
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "!");
        app.edited();
        app.act(Action::File(FileAction::Menu(from.clone())))
            .unwrap();
        app.act(Action::Filter("rename".into())).unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), "fileRename");
        app.act(Action::Filter("after".into())).unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        wait(&mut app);
        assert!(!from.exists());
        let doc = app.tabs.current().unwrap();
        assert_eq!(doc.path.as_ref().unwrap(), &to.join("file.rs"));
        assert!(doc.dirty());
        assert!(app.file_command("fileTrash", Some(to.clone())).is_err());
        assert_eq!(app.saved_points()[Path::new("after/file.rs")], [2]);
        app.cmd("undo").unwrap();
        assert!(!app.tabs.current().unwrap().dirty());
        assert_eq!(
            fs::read_to_string(to.join("file.rs")).unwrap(),
            "first\nsecond"
        );
    }
    #[test]
    fn file_create_revert_restore_and_cancel_trash() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.cmd("fileNew").unwrap();
        app.act(Action::Filter("new/one.txt".into())).unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        wait(&mut app);
        let path = root.join("new/one.txt");
        assert!(path.is_file());
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "unsaved");
        fs::write(&path, "external").unwrap();
        app.cmd("fileRevert").unwrap();
        app.finish_review(app.review_id, true).unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "external");
        assert!(!app.tabs.current().unwrap().dirty());
        fs::remove_file(&path).unwrap();
        app.cmd("fileRecreate").unwrap();
        app.finish_review(app.review_id, true).unwrap();
        app.cmd("fileTrash").unwrap();
        app.finish_review(app.review_id, false).unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "external");
    }
}
