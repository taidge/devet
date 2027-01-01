//! Explorer selection and commands bound to a snapshot of its resources.
use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};

const CHANGED: &str = "File selection changed. Open file actions again.";

pub(super) fn batch_command(cmd: &str) -> bool {
    matches!(
        cmd,
        "explorer.undo"
            | "explorer.redo"
            | "fileCopyPath"
            | "fileCopyRelative"
            | "openInIntegratedTerminal"
            | "openInTerminal"
            | "compareSelected"
            | "filesExplorer.findInFolder"
    )
}

impl App {
    // Keep rows and selection in the same order as the rendered, expanded
    // tree. Do not start another filesystem walk on every pointer gesture.
    pub(in crate::app) fn set_tree_rows(&mut self, mut rows: Vec<Item>) {
        let previous = std::mem::take(&mut self.files.rows);
        self.files.rows = rows
            .iter()
            .filter_map(|item| match &item.action {
                Action::Toggle(path) | Action::Open(path, _) => Some((path.clone(), item.depth)),
                _ => None,
            })
            .collect();
        if previous != self.files.rows {
            self.ui.tree_version.revise(|n| *n = n.wrapping_add(1));
            set(self.ui.tree_drop, None);
        }
        self.files.selection.reconcile(&self.files.rows);
        self.mark_tree_rows(&mut rows);
        set(self.ui.tree, rows);
        self.tree_focus_marker();
    }

    pub(in crate::app) fn tree_focus_marker(&self) {
        let path = if self.focus == Focus::Explorer && self.panel == "explorer" {
            self.files.selection.focused().map(Path::to_owned)
        } else {
            None
        };
        if self.ui.tree_focus.with_untracked(|old| old != &path) {
            let reveal = path.is_some();
            set(self.ui.tree_focus, path);
            if reveal {
                self.ui.reveal_explorer(&self.scope);
            }
        }
    }

    fn mark_tree_rows(&self, rows: &mut [Item]) {
        let selected: HashSet<_> = self.files.selection.selected().iter().collect();
        let current = self
            .tabs
            .current()
            .and_then(|doc| doc.path.as_ref())
            .filter(|_| selected.is_empty() && self.files.selection.focused().is_none());
        for (row, (path, _)) in rows.iter_mut().zip(&self.files.rows) {
            row.active = selected.contains(path) || current == Some(path);
        }
    }

    fn paint_selection(&self) {
        let mut rows = self.ui.tree.get_untracked();
        self.mark_tree_rows(&mut rows);
        set(self.ui.tree, rows);
        self.tree_focus_marker();
    }

    fn tree_position(&self, path: &Path) -> Option<usize> {
        self.files.rows.iter().position(|(p, _)| p == path)
    }

    fn tree_dir(&self, at: usize) -> bool {
        self.ui
            .tree
            .with_untracked(|rows| matches!(rows[at].action, Action::Toggle(_)))
    }

    pub(super) fn tree_click(
        &mut self,
        path: PathBuf,
        toggle: bool,
        range: bool,
    ) -> Result<(), String> {
        if self.panel != "explorer" {
            return Err(CHANGED.into());
        }
        let at = self.tree_position(&path).ok_or(CHANGED)?;
        let dir = self.tree_dir(at);
        if !toggle && !range && resource_is_dir(&path) != Some(dir) {
            return Err(CHANGED.into());
        }
        self.files
            .selection
            .click(&self.files.rows, &path, toggle, range);
        if toggle || range {
            self.paint_selection();
        } else if dir {
            self.act(Action::Toggle(path))?;
        } else {
            return self.open(path, None);
        }
        self.focus(Focus::Explorer);
        Ok(())
    }

    pub(in crate::app) fn reveal_tree_document(&mut self) {
        let id = self.tabs.active;
        if self.files.revealed != id {
            self.files.revealed = id;
            let path = self.tabs.current().and_then(|d| d.path.as_deref());
            if self.files.selection.focused() != path {
                self.files.selection.clear();
            }
        }
    }

    pub(in crate::app) fn focus_tree(&mut self) {
        if self.files.selection.focused().is_none() {
            let index = self
                .tabs
                .current()
                .and_then(|d| d.path.as_deref())
                .and_then(|path| self.tree_position(path))
                .unwrap_or(0);
            if let Some((path, _)) = self.files.rows.get(index) {
                self.files
                    .selection
                    .click(&self.files.rows, path, false, false);
            }
        }
        self.paint_selection();
        self.focus(Focus::Explorer);
    }

    pub(in crate::app) fn tree_key(
        &mut self,
        key: &str,
        toggle: bool,
        range: bool,
    ) -> Result<(), String> {
        if self.focus != Focus::Explorer || self.panel != "explorer" {
            return Ok(());
        }
        if key == "escape" {
            self.files.selection.clear();
            self.paint_selection();
            self.focus(Focus::Code);
            return Ok(());
        }
        let rows = &self.files.rows;
        if rows.is_empty() {
            return Ok(());
        }
        let at = self
            .files
            .selection
            .focused()
            .and_then(|p| self.tree_position(p))
            .unwrap_or(0);
        let (path, depth) = &rows[at];
        let dir = self.tree_dir(at);
        let next = match key {
            "all" => {
                self.files.selection.select_all(rows);
                None
            }
            "space" => {
                self.files.selection.click(rows, path, toggle, range);
                None
            }
            "findInFolder" => return self.file_command("filesExplorer.findInFolder", None),
            "menu" => return self.file_action(FileAction::Menu(path.clone())),
            "copy" | "relative" => {
                return self.copy_tree_paths(self.files.selection.context(), key == "relative");
            }
            "open" => return self.tree_click(path.clone(), false, false),
            "up" => at.checked_sub(1),
            "down" => (at + 1 < rows.len()).then_some(at + 1),
            "home" => Some(0),
            "end" => Some(rows.len() - 1),
            "left" if dir && self.expanded.contains(path) => {
                return self.act(Action::Toggle(path.clone()));
            }
            "left" => rows[..at].iter().rposition(|(_, n)| n < depth),
            "right" if dir && !self.expanded.contains(path) => {
                return self.act(Action::Toggle(path.clone()));
            }
            "right" => rows.get(at + 1).filter(|(_, n)| n > depth).map(|_| at + 1),
            _ => return Ok(()),
        };
        if let Some(next) = next {
            let dest = &rows[next].0;
            if range {
                if self.files.selection.focused().is_none() {
                    self.files.selection.focus(path);
                }
                self.files.selection.click(rows, dest, false, true);
            } else {
                self.files.selection.focus(dest);
            }
        }
        self.paint_selection();
        Ok(())
    }

    pub(in crate::app) fn restore_tree_after_picker(&self, action: &Action) -> bool {
        if self.panel != "explorer" {
            return false;
        }
        self.ui.palette.with_untracked(|mode| match mode.as_str() {
            "commands" if self.command_origin == Focus::Explorer => matches!(action,Action::Cmd(cmd) if
                batch_command(cmd) || matches!(cmd.as_str(),"fileActions"|"selectForCompare"|"compareFiles"|"copyFilePath"|"copyRelativeFilePath"|"dismiss")),
            "fileActions" if self.files.from_tree => matches!(action,Action::File(FileAction::Request(..)|FileAction::Batch(..)))
                || matches!(action,Action::Cmd(cmd) if cmd == "dismiss"),
            _=>false
        })
    }

    pub(in crate::app) fn tree_context(&self) -> Vec<PathBuf> {
        if self.focus == Focus::Explorer && self.panel == "explorer" {
            self.files.selection.context()
        } else {
            Vec::new()
        }
    }

    pub(super) fn tree_menu(&mut self, path: PathBuf) -> Result<(), String> {
        if !path.starts_with(&self.root) {
            return Err(CHANGED.into());
        }
        if self.tree_position(&path).is_some() {
            self.files.selection.menu(Some(&path));
            self.paint_selection();
            self.focus(Focus::Explorer);
        } else {
            // Root toolbar or an explicit resource supplied outside the tree.
            self.files.selection.clear();
            self.paint_selection();
        }
        self.file_command("fileActions", Some(path))
    }

    pub(super) fn snapshot_menu(&mut self, path: &Path) {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        let context = self.tree_context();
        self.files.from_tree = context.iter().any(|p| p == path);
        self.files.menu = if self.files.from_tree {
            self.ui.tree.with_untracked(|rows| {
                let kinds: HashMap<_, _> = rows
                    .iter()
                    .filter_map(|item| match &item.action {
                        Action::Toggle(path) => Some((path, true)),
                        Action::Open(path, _) => Some((path, false)),
                        _ => None,
                    })
                    .collect();
                context
                    .into_iter()
                    .map(|p| {
                        let kind = kinds.get(&p).copied();
                        (p, kind)
                    })
                    .collect()
            })
        } else {
            vec![(path.to_owned(), resource_is_dir(path))]
        };
        self.files.serial = SERIAL.fetch_add(1, Ordering::Relaxed);
    }

    pub(super) fn validate_batch(&self, cmd: &str, serial: u64) -> Result<(), String> {
        if !batch_command(cmd)
            || serial != self.files.serial
            || !self.files.from_tree
            || self.files.menu.len() < 2
            || self.panel != "explorer"
            || self.files.selection.context().iter().ne(self
                .files
                .menu
                .iter()
                .map(|(path, _)| path))
        {
            return Err(CHANGED.into());
        }
        for (path, kind) in &self.files.menu {
            if kind.is_none()
                || *kind != resource_is_dir(path)
                || !dunce::canonicalize(path).is_ok_and(|p| p.starts_with(&self.root))
            {
                return Err(CHANGED.into());
            }
        }
        Ok(())
    }

    pub(super) fn tree_batch(&mut self, cmd: &str, serial: u64) -> Result<(), String> {
        self.validate_batch(cmd, serial)?;
        if matches!(cmd, "explorer.undo" | "explorer.redo") {
            return self.explorer_history(cmd == "explorer.redo");
        }
        let resources = self.files.menu.iter().map(|(p, _)| p.clone()).collect();
        if matches!(cmd, "fileCopyPath" | "fileCopyRelative") {
            return self.copy_tree_paths(resources, cmd == "fileCopyRelative");
        }
        if matches!(cmd, "compareSelected" | "filesExplorer.findInFolder") {
            return self.resource_command(cmd, resources);
        }
        let integrated = cmd == INTEGRATED.0;
        if !self.files.terminal_kind.allows(integrated)
            || !TerminalKind::explorer(&self.root).allows(integrated)
        {
            return Err("Terminal options changed. Open file actions again.".into());
        }
        self.open_resource_terminals(resources, integrated)
    }

    pub(super) fn tree_copy_text(&self, paths: &[PathBuf], relative: bool) -> String {
        use std::path::{MAIN_SEPARATOR, MAIN_SEPARATOR_STR};
        let key = if relative {
            "explorer.copyRelativePathSeparator"
        } else {
            "explorer.copyPathSeparator"
        };
        let settings = devet_config::settings::load(&self.root).unwrap_or_default();
        let sep = settings
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| matches!(*s, "/" | "\\"))
            .unwrap_or(MAIN_SEPARATOR_STR);
        paths
            .iter()
            .map(|path| {
                let value = if relative {
                    path.strip_prefix(&self.root).unwrap_or(path)
                } else {
                    path.as_path()
                };
                value.to_string_lossy().replace(['/', MAIN_SEPARATOR], sep)
            })
            .collect::<Vec<_>>()
            .join(if cfg!(windows) { "\r\n" } else { "\n" })
    }

    pub(in crate::app) fn copy_tree_paths(
        &self,
        paths: Vec<PathBuf>,
        relative: bool,
    ) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        let text = self.tree_copy_text(&paths, relative);
        arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(text))
            .map_err(|e| e.to_string())?;
        if paths.len() == 1 {
            self.status("Path copied");
        } else {
            self.status(format!("{} paths copied", paths.len()));
        }
        Ok(())
    }
}
