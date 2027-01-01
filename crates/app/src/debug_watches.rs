//! Watch list edits are independent of the stop. Expanding a watch additionally
//! requires the paused frame and an opaque node in that frame's current tree.
use super::*;
use devet_storage::{MAX_WATCHES, WATCH_BYTES};

const PICK: &str = "debugWatchPick";
const EDIT: &str = "debugWatchEdit";
const TREE: &str = "debugWatchTree";
const MENU: &str = "debugWatchMenu";
#[path = "debug_watch_find.rs"]
mod find;
#[path = "debug_watch_menu.rs"]
mod menu;
const STALE: &str = "Watch list changed. Choose the expression again.";

pub(super) struct Dialog {
    return_to_watch: bool,
    session: u64,
    version: u64,
    token: u64,
    op: &'static str,
    edit_id: Option<String>,
    search: Option<find::Search>,
    menu: Option<menu::Target>,
}

pub(super) fn validate(items: &[Watch]) -> Result<(), String> {
    if items.len() > MAX_WATCHES {
        return Err(format!("Watch supports up to {MAX_WATCHES} expressions"));
    }
    let mut seen = std::collections::HashSet::new();
    for item in items {
        if !dap::WatchEntry::valid_name(&item.expression) {
            return Err(format!(
                "Enter a watch expression up to {WATCH_BYTES} bytes"
            ));
        }
        if !dap::WatchEntry::valid_id(&item.id) || !seen.insert(&item.id) {
            return Err("Invalid or duplicate Watch identifier".into());
        }
    }
    Ok(())
}

fn row(label: String, detail: &str, action: Action) -> Item {
    Item {
        label: label.replace(char::is_control, " "),
        detail: detail.to_owned(),
        action,
        icon: "debug".into(),
        active: false,
        depth: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_id_collisions_are_duplicates_and_invalid_ids_never_replace_the_list() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, dir.path());
        app.set_watches(vec![Watch::new("a".into()), Watch::new("a".into())])
            .unwrap();
        let saved = app.saved_watch_entries();
        let version = app.debug.state.watch_version;
        for id in ["", "invalid id", saved[0].id.as_str()] {
            let mut list = app.debug.state.watches.clone();
            list[1].id = id.to_owned();
            list[1].expression = "b".into();
            assert!(app.set_watches(list).is_err());
            assert_eq!(app.saved_watch_entries(), saved);
            assert_eq!(app.debug.state.watch_version, version);
        }
        assert!(
            app.watch_action(app.debug.serial, version, "a".into(), "remove")
                .is_err()
        );
        app.watch_action(app.debug.serial, version, saved[1].id.clone(), "remove")
            .unwrap();
        assert_eq!(app.saved_watch_entries(), saved[..1]);
    }

    #[test]
    fn mounted_keyboard_watch_commands_filter_rename_reorder_and_remove() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1024, 750, 1.).unwrap();
        let mut app = create(&win, dir.path());
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let command = |name: &str| Action::Cmd(name.into());
        let select = |app: &mut App, query: &str| {
            app.act(Action::Filter(query.into())).unwrap();
            app.act(command("choose")).unwrap();
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        };
        for expr in ["user.name", "user.age", "user.id"] {
            app.act(command("commands")).unwrap();
            select(&mut app, "debug: add watch expression");
            assert_eq!(app.ui.palette.get_untracked(), EDIT);
            select(&mut app, expr);
        }
        app.act(command("debugRenameWatch")).unwrap();
        select(&mut app, "AGE");
        assert_eq!(app.ui.filter.get_untracked(), "user.age");
        select(&mut app, "birth_year");
        app.act(command("debugWatchDown")).unwrap();
        select(&mut app, "birth");
        assert_eq!(app.saved_watches(), ["user.name", "user.id", "birth_year"]);
        app.act(command("debugRemoveWatch")).unwrap();
        select(&mut app, ".id");
        assert_eq!(app.saved_watches(), ["user.name", "birth_year"]);
        app.act(command("debugRenameWatch")).unwrap();
        select(&mut app, ".name");
        let stale = app.ui.choices.get_untracked()[0].action.clone();
        app.reset_debugger();
        app.act(command("debugAddWatch")).unwrap();
        assert!(app.act(stale).is_err());
        assert_eq!(app.ui.palette.get_untracked(), EDIT);
        select(&mut app, "name");
        assert_eq!(app.saved_watches(), ["name"]);
    }
}

impl App {
    #[cfg(test)]
    pub(in crate::app) fn saved_watches(&self) -> Vec<String> {
        self.debug
            .state
            .watches
            .iter()
            .map(|w| w.expression.clone())
            .collect()
    }

    pub(in crate::app) fn saved_watch_entries(&self) -> Vec<dap::WatchEntry> {
        self.debug.state.watches.iter().map(Watch::entry).collect()
    }

    pub(in crate::app) fn restore_watches(&mut self, entries: Vec<dap::WatchEntry>) {
        // Restoring the workspace must not evaluate expressions. The first
        // paused frame of a user-initiated debug session will request values.
        self.debug.state.watch_version += 1;
        self.debug.state.watches = entries.into_iter().map(Watch::from_entry).collect();
        self.debug_sidebar();
    }

    pub(super) fn debug_watches_text(&self) -> Result<String, String> {
        let watches = &self.debug.state.watches;
        if watches.is_empty() {
            return Err("No watch expressions to copy".into());
        }
        if watches.iter().any(|w| w.text.truncated) {
            return Err(
                "Some watch values were truncated. Use Copy Value on an individual row.".into(),
            );
        }
        Ok(watches
            .iter()
            .map(|w| {
                format!(
                    "{}: {}",
                    w.expression,
                    w.original_value().or(w.value.as_deref()).unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n"))
    }

    fn current_watch_list(&self, session: u64, version: u64) -> bool {
        session == self.debug.serial
            && self.debug.state.session_id == session
            && self.debug.state.watch_version == version
    }

    fn watch_dialog_origin(&self) -> bool {
        self.focus == Focus::Watch
            || (self.focus == Focus::Palette
                && matches!(&self.debug.prompt,Some(Prompt::Watches(d)) if d.return_to_watch))
    }

    pub(in crate::app) fn cancel_watch_dialog(&mut self) -> bool {
        if self.focus != Focus::Palette
            || !self.watch_dialog_origin()
            || !matches!(
                self.ui.palette.get_untracked().as_str(),
                PICK | EDIT | TREE | MENU
            )
        {
            return false;
        }
        self.dismiss_watch_prompt();
        true
    }

    pub(in crate::app) fn watch_tree(
        &mut self,
        session: u64,
        at: dap::PausedAt,
        version: u64,
        target: u64,
        key: u64,
        action: dap::VariableAction,
    ) -> Result<(), String> {
        let s = &self.debug.state;
        if !self.current_watch_list(session, version)
            || self.debug.stopping
            || s.paused_at() != Some(at)
            || at.frame.is_none()
            || s.motion_pending
            || s.value_pending()
            || s.run_target.is_some()
            || target == 0
            || !s.watches.iter().any(|w| {
                std::iter::once(&w.node)
                    .chain(w.children.iter().map(|c| &c.node))
                    .any(|n| n.target == target && n.key == key && n.allows(action))
            })
        {
            return Err(STALE.into());
        }
        self.debug_control(Control::WatchTree {
            at,
            version,
            target,
            key,
            action,
        })
    }

    pub(super) fn watch_command(&mut self, cmd: &str) -> Result<(), String> {
        let op = match cmd {
            "debugAddWatch" => "add",
            "debugRenameWatch" => "rename",
            "debugRemoveWatch" => "remove",
            "debugCopyWatch" => "copy",
            "debugCopyWatches" => "copyAll",
            "debugWatchUp" => "up",
            "debugWatchDown" => "down",
            _ => return Err("Unknown watch command".into()),
        };
        let s = &self.debug.state;
        if matches!(op, "add" | "copyAll") {
            return self.watch_action(s.session_id, s.watch_version, String::new(), op);
        }
        if s.watches.is_empty() {
            return Err("Add a watch expression first".into());
        }
        if matches!(op, "up" | "down") && s.watches.len() < 2 {
            return Err("Add a second expression to reorder watches".into());
        }
        self.open_watch_prompt(PICK, op, None);
        Ok(())
    }

    fn open_watch_prompt(&mut self, mode: &str, op: &'static str, index: Option<usize>) {
        self.debug.value_token += 1;
        let original = index.map(|i| &self.debug.state.watches[i]);
        let dialog = Dialog {
            return_to_watch: self.watch_dialog_origin(),
            session: self.debug.serial,
            version: self.debug.state.watch_version,
            token: self.debug.value_token,
            op,
            edit_id: original.map(|w| w.id.clone()),
            search: None,
            menu: None,
        };
        self.debug_prompt(
            mode,
            original.map(|w| w.expression.clone()).unwrap_or_default(),
            Prompt::Watches(dialog),
        );
    }

    pub(in crate::app) fn watch_action(
        &mut self,
        session: u64,
        version: u64,
        id: String,
        op: &'static str,
    ) -> Result<(), String> {
        if !self.current_watch_list(session, version)
            || (matches!(op, "add" | "copyAll" | "toggle" | "clear") && !id.is_empty())
        {
            return Err(STALE.into());
        }
        let list = &self.debug.state.watches;
        let index = || list.iter().position(|w| w.id == id).ok_or(STALE);
        match op {
            "add" => {
                if list.len() >= MAX_WATCHES {
                    return Err(format!("Watch supports up to {MAX_WATCHES} expressions"));
                }
                self.open_watch_prompt(EDIT, op, None);
            }
            "rename" => {
                self.open_watch_prompt(EDIT, op, Some(index()?));
            }
            "remove" | "up" | "down" => {
                let i = index()?;
                let mut watches = list.clone();
                let status = match op {
                    "remove" => {
                        watches.remove(i);
                        "Watch removed"
                    }
                    "up" if i > 0 => {
                        watches.swap(i, i - 1);
                        "Watch moved up"
                    }
                    "down" if i + 1 < watches.len() => {
                        watches.swap(i, i + 1);
                        "Watch moved down"
                    }
                    _ => return Err("Watch is already at the boundary".into()),
                };
                let destination = watches.iter().position(|w| w.id == id);
                self.set_watches(watches)?;
                if let Some(i) = destination {
                    self.panel = "debugging";
                    self.ui.debug.show_watches();
                    self.layout();
                    self.ui.debug.reveal_watch(&self.scope, i, None);
                } else if self.focus == Focus::Watch {
                    self.select_after_watch_removal(i);
                }
                self.status(status);
            }
            "copyAll" | "copy" => {
                let text = if op == "copy" {
                    list[index()?].expression.clone()
                } else {
                    self.debug_watches_text()?
                };
                self.debug.variable_copy = None;
                variables::write_clipboard(text)?;
                self.dismiss_watch_prompt();
                self.status(if op == "copy" {
                    "Watch expression copied"
                } else {
                    "Watch values copied"
                });
            }
            "toggle" => self.toggle_watch()?,
            "clear" => self.debug_cmd("debugClearWatch")?,
            _ => return Err("Unknown watch action".into()),
        }
        Ok(())
    }

    pub(in crate::app) fn dismiss_watch_prompt(&mut self) {
        if !matches!(
            self.ui.palette.get_untracked().as_str(),
            PICK | EDIT | TREE | MENU
        ) {
            return;
        }
        let return_to_watch = self.watch_dialog_origin();
        self.debug.prompt = None;
        set(self.ui.palette, String::new());
        set(self.ui.filter, String::new());
        set(self.ui.choices, vec![]);
        if self.focus == Focus::Palette {
            self.focus(if return_to_watch && self.watch_visible() {
                Focus::Watch
            } else if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
        }
    }

    pub(in crate::app) fn submit_watch(&mut self, token: u64) -> Result<(), String> {
        let Some(Prompt::Watches(d)) = &self.debug.prompt else {
            return Err(STALE.into());
        };
        if self.ui.palette.get_untracked() != EDIT || token != d.token {
            return Err(STALE.into());
        }
        if !self.current_watch_list(d.session, d.version) {
            self.dismiss_watch_prompt();
            return Err(STALE.into());
        }
        let text = self.ui.filter.get_untracked();
        let expr = text.trim();
        let mut watches = self.debug.state.watches.clone();
        let mut removed = None;
        let (message, reveal) = if let Some(id) = &d.edit_id {
            let i = watches.iter().position(|w| &w.id == id).ok_or(STALE)?;
            if expr.is_empty() {
                watches.remove(i);
                removed = Some(i);
                ("Watch removed", None)
            } else if watches[i].expression == expr {
                self.dismiss_watch_prompt();
                return Ok(());
            } else {
                // A rename invalidates only this row's runtime data. Its ID
                // still owns the selection and the saved workspace entry.
                watches[i] = Watch::from_entry(dap::WatchEntry {
                    id: id.clone(),
                    name: expr.to_owned(),
                });
                ("Watch expression updated", Some(i))
            }
        } else if expr.is_empty() {
            self.dismiss_watch_prompt();
            return Ok(());
        } else {
            watches.push(Watch::new(expr.to_owned()));
            ("Watch expression added", Some(watches.len() - 1))
        };
        self.set_watches(watches)?;
        self.panel = "debugging";
        self.ui.debug.show_watches();
        self.layout();
        if let Some(i) = reveal {
            self.ui.debug.reveal_watch(&self.scope, i, None);
        } else if self.focus == Focus::Watch
            && let Some(i) = removed
        {
            self.select_after_watch_removal(i);
        }
        self.status(message);
        Ok(())
    }

    pub(super) fn watch_choices(&mut self) -> bool {
        let mode = self.ui.palette.get_untracked();
        if mode == MENU {
            self.watch_menu_choices();
            return true;
        }
        if mode == TREE {
            self.watch_matches();
            return true;
        }
        if !matches!(mode.as_str(), EDIT | PICK) {
            return false;
        }
        let Some(Prompt::Watches(d)) = &self.debug.prompt else {
            self.dismiss_watch_prompt();
            return true;
        };
        if !self.current_watch_list(d.session, d.version) {
            self.dismiss_watch_prompt();
            return true;
        }
        let list = &self.debug.state.watches;
        let labels = crate::ui::Ui::watch_labels(list);
        let text = self.ui.filter.get_untracked();
        let expr = text.trim();
        let mut rows = Vec::new();
        if mode == EDIT {
            let mut detail = "Enter to apply";
            let label = if expr.len() > WATCH_BYTES || expr.contains('\0') {
                detail = "Edit to continue";
                format!("Use up to {WATCH_BYTES} bytes without NUL characters")
            } else if let Some(i) = list.iter().position(|w| d.edit_id.as_ref() == Some(&w.id)) {
                let original = &labels[i];
                if expr.is_empty() {
                    format!("Remove {original}")
                } else if expr == list[i].expression {
                    "Keep current expression".into()
                } else {
                    format!("Rename {original}")
                }
            } else if expr.is_empty() {
                detail = "Esc to close";
                "Enter a watch expression".into()
            } else {
                "Add to Watch".into()
            };
            rows.push(row(label, detail, Action::SubmitWatch(d.token)));
        } else {
            let detail = match d.op {
                "rename" => "Rename",
                "remove" => "Remove",
                "up" => "Move up",
                "down" => "Move down",
                _ => "Copy expression",
            };
            let query = expr.to_lowercase();
            let words: Vec<_> = query.split_whitespace().collect();
            for (i, (w, label)) in list.iter().zip(labels).enumerate() {
                let lower = label.to_lowercase();
                if d.op == "up" && i == 0
                    || d.op == "down" && i + 1 == list.len()
                    || !words.iter().all(|word| lower.contains(word))
                {
                    continue;
                }
                rows.push(row(
                    label,
                    detail,
                    Action::WatchAction(d.session, d.version, w.id.clone(), d.op),
                ));
            }
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(item) = rows.get_mut(self.choice) {
            item.active = true;
        }
        set(self.ui.choices, rows);
        true
    }
}
