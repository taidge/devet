//! Local VSIX management. Picker rows hold indices into a single inventory
//! snapshot, never paths supplied by the extension or an earlier dialog.
use super::*;
use devet_extensions::{Installed, Store};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    menu: Option<Menu>,
    pending: Option<Pending>,
}

struct Pending {
    id: u64,
    writing: bool,
    cancelled: Arc<AtomicBool>,
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

struct Menu {
    focus: Focus,
    root: PathBuf,
    page: Page,
    enabled: Option<bool>,
    filter: String,
    items: Vec<Installed>,
    errors: Vec<(String, String)>,
    actions: Vec<Op>,
}

#[derive(Clone, Copy)]
enum Page {
    List,
    Details(usize),
    Confirm(usize),
    Busy(&'static str),
}

use super::editor_theme::ThemeKind;

#[derive(Clone, Copy)]
enum Op {
    Close,
    List,
    Install,
    Details(usize),
    Toggle(usize),
    Update(usize),
    Confirm(usize),
    Remove(usize),
    Theme(usize, usize, ThemeKind),
    Info,
}

enum Job {
    List,
    Install(Vec<PathBuf>),
    Toggle(Installed),
    Update(Installed, PathBuf),
    Remove(Installed),
    Theme(Installed, String, ThemeKind),
}

pub(super) struct Complete {
    id: u64,
    listing: Result<Vec<Installed>, String>,
    changed: usize,
    errors: Vec<(String, String)>,
    theme: Option<(String, PathBuf, String, ThemeKind)>,
}

impl Job {
    fn label(&self) -> &'static str {
        match self {
            Self::List => "Loading installed extensions…",
            Self::Install(_) => "Installing extensions…",
            Self::Toggle(item) if item.enabled => "Disabling extension…",
            Self::Toggle(_) => "Enabling extension…",
            Self::Update(..) => "Updating extension…",
            Self::Remove(_) => "Uninstalling extension…",
            Self::Theme(..) => "Checking installed theme…",
        }
    }

    fn run(self, id: u64, store: &Store, cancelled: &AtomicBool) -> Complete {
        let mut changed = 0;
        let mut errors = Vec::new();
        let mut theme = None;
        let mut record = |name: &str, result: Result<(), String>| match result {
            Ok(()) => changed += 1,
            Err(error) => errors.push((name.to_owned(), error)),
        };
        // Cancellation is between transactions. Interrupting a commit could
        // otherwise leave the inventory out of sync with its directories.
        if !cancelled.load(Ordering::Acquire) {
            match self {
                Self::Install(paths) => {
                    for path in paths {
                        if cancelled.load(Ordering::Acquire) {
                            break;
                        }
                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                        record(&name, store.install(&path, false).map(|_| ()));
                    }
                }
                Self::Toggle(item) => {
                    record(
                        &item.manifest.id,
                        store.set_enabled(&item, !item.enabled).map(|_| ()),
                    );
                }
                Self::Update(item, path) => {
                    record(
                        &item.manifest.id,
                        store.update(&item, &path, false).map(|_| ()),
                    );
                }
                Self::Remove(item) => record(&item.manifest.id, store.uninstall(&item)),
                Self::Theme(item, name, kind) => theme = Some((item, name, kind)),
                Self::List => {}
            }
        }
        let listing = store.list();
        let theme = theme.and_then(|(item, name, kind)| {
            if listing.as_ref().is_ok_and(|items| items.contains(&item))
                && item.enabled
                && let Ok(directory) = dunce::canonicalize(&item.directory)
            {
                Some((item.manifest.id, directory, name, kind))
            } else {
                errors.push((
                    item.manifest.id,
                    "Extension changed. Select it again.".into(),
                ));
                None
            }
        });
        Complete {
            id,
            listing,
            changed,
            errors,
            theme,
        }
    }
}

fn matches_filter(query: &str, text: &str, enabled: Option<bool>) -> bool {
    if query.is_empty() {
        return true;
    }
    let text = text.to_lowercase();
    query.split_whitespace().all(|word| match (word, enabled) {
        ("@enabled" | "enabled", Some(value)) => value,
        ("@disabled" | "disabled", Some(value)) => !value,
        ("@installed", Some(_)) => true,
        _ => text.contains(word),
    })
}

impl Menu {
    fn mode(&self) -> &'static str {
        match self.page {
            Page::List => match self.enabled {
                Some(true) => "extensionsEnabled",
                Some(false) => "extensionsDisabled",
                None => "extensions",
            },
            Page::Details(_) => "extensionDetails",
            Page::Confirm(_) => "extensionConfirm",
            Page::Busy(_) => "extensionBusy",
        }
    }

    fn rows(&mut self, serial: u64, filter: &str) -> Vec<Item> {
        let query = filter.trim().to_lowercase();
        let mut rows = Vec::new();
        self.actions.clear();
        let mut add = |op: Op, icon: &str, label: &str, detail: &str| {
            if matches!(self.page, Page::Details(_))
                && !matches_filter(&query, &format!("{label} {detail}"), None)
            {
                return;
            }
            let index = self.actions.len();
            self.actions.push(op);
            rows.push(Item {
                label: label.to_owned(),
                detail: detail.to_owned(),
                icon: icon.to_owned(),
                action: Action::Extension(serial, index),
                depth: 0,
                active: false,
            });
        };
        match self.page {
            Page::Busy(message) => {
                add(Op::Close, "close", message, "Esc to close");
            }
            Page::Confirm(index) => {
                let m = &self.items[index].manifest;
                let name = format!("{} v{}", m.id, m.version);
                // Filtering must never make Enter pick the destructive row.
                add(Op::Details(index), "back", "Cancel", &name);
                add(Op::Remove(index), "trash", "Uninstall", &name);
            }
            Page::List => {
                let mut any = false;
                for (file, error) in &self.errors {
                    if matches_filter(&query, &format!("{file} {error}"), None) {
                        add(Op::Info, "error", &format!("Failed · {file}"), error);
                    }
                }
                for (i, item) in self.items.iter().enumerate() {
                    let m = &item.manifest;
                    if self.enabled.is_some_and(|enabled| enabled != item.enabled)
                        || (!query.is_empty()
                            && !matches_filter(
                                &query,
                                &format!(
                                    "{} {} {} {} {} {} {}",
                                    m.id,
                                    m.display_name,
                                    m.version,
                                    m.description,
                                    m.themes.join(" "),
                                    m.icon_themes.join(" "),
                                    m.product_icon_themes.join(" ")
                                ),
                                Some(item.enabled),
                            ))
                    {
                        continue;
                    }
                    any = true;
                    let (icon, status) = if item.enabled {
                        ("ref-on", "Enabled")
                    } else {
                        ("ref-off", "Disabled")
                    };
                    add(
                        Op::Details(i),
                        icon,
                        &m.display_name,
                        &format!("{status} · v{} · {}", m.version, m.id),
                    );
                }
                if query.is_empty() {
                    if !any && self.errors.is_empty() {
                        let empty = match self.enabled {
                            Some(true) => "No enabled extensions",
                            Some(false) => "No disabled extensions",
                            None => "No installed extensions",
                        };
                        add(Op::Info, "info", empty, "Managed by Devet");
                    }
                    add(
                        Op::Install,
                        "new",
                        "Install from VSIX…",
                        "Select one or more local files",
                    );
                }
            }
            Page::Details(index) => {
                let item = &self.items[index];
                let m = &item.manifest;
                let status = if item.enabled { "Enabled" } else { "Disabled" };
                add(
                    Op::Info,
                    "info",
                    &m.display_name,
                    &format!("v{} · {status} · {}", m.version, m.id),
                );
                if !m.description.is_empty() {
                    add(Op::Info, "info", &m.description, "Description");
                }
                let code = if m.has_code {
                    "Extension code is not run"
                } else {
                    "No executable entry point"
                };
                add(Op::Info, "lock", code, "Declarative contributions only");
                if item.enabled {
                    add(Op::Toggle(index), "ref-off", "Disable", &m.id);
                } else {
                    add(Op::Toggle(index), "ref-on", "Enable", &m.id);
                }
                add(Op::Update(index), "refresh", "Update from VSIX…", &m.id);
                add(Op::Confirm(index), "trash", "Uninstall…", &m.id);
                for (kind, themes) in [
                    (ThemeKind::Color, &m.themes),
                    (ThemeKind::FileIcon, &m.icon_themes),
                    (ThemeKind::ProductIcon, &m.product_icon_themes),
                ] {
                    let title = kind.title();
                    for (i, name) in themes.iter().enumerate() {
                        if !item.enabled {
                            add(
                                Op::Info,
                                "photo",
                                name,
                                "Enable extension to use this theme",
                            );
                        } else if themes.len() > 1 {
                            add(
                                Op::Theme(index, i, kind),
                                "photo",
                                &format!("Use {title} · {name}"),
                                "Preview…",
                            );
                        } else {
                            add(
                                Op::Theme(index, i, kind),
                                "photo",
                                &format!("Use {title}…"),
                                name,
                            );
                        }
                    }
                }
                add(Op::List, "back", "Back to Extensions", "");
            }
        }
        rows
    }
}

impl App {
    pub(super) fn extension_busy(&self) -> bool {
        self.extensions
            .pending
            .as_ref()
            .is_some_and(|pending| pending.writing)
    }

    fn extension_page(&mut self, page: Page) {
        let Some(menu) = &mut self.extensions.menu else {
            return;
        };
        if matches!(menu.page, Page::List) {
            menu.filter = self.ui.filter.get_untracked();
        }
        menu.page = page;
        let filter = if matches!(page, Page::List) {
            menu.filter.clone()
        } else {
            String::new()
        };
        set(self.ui.palette, menu.mode().to_owned());
        set(self.ui.filter, filter);
        self.choice = 0;
        self.extension_choices();
        self.focus(Focus::Palette);
        self.reveal_choice();
    }

    pub(super) fn extension_choices(&mut self) -> bool {
        let Some(menu) = self.extensions.menu.as_mut() else {
            return false;
        };
        if !self.ui.palette.with_untracked(|mode| mode == menu.mode()) {
            return false;
        }
        self.extensions.serial = self.extensions.serial.wrapping_add(1);
        let mut rows = menu.rows(self.extensions.serial, &self.ui.filter.get_untracked());
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        true
    }

    pub(super) fn dismiss_extensions(&mut self) -> bool {
        let Some(menu) = self.extensions.menu.take() else {
            return false;
        };
        if let Some(pending) = &self.extensions.pending {
            pending.cancelled.store(true, Ordering::Release);
            // Finish the current write, even after the dialog goes away.
            // Reads may immediately be superseded by another request.
            if !pending.writing {
                self.extensions.pending = None;
            }
        }
        if !self.ui.palette.with_untracked(|mode| mode == menu.mode()) {
            return false;
        }
        set(self.ui.palette, String::new());
        set(self.ui.filter, String::new());
        set(self.ui.choices, Vec::new());
        self.choice = 0;
        self.focus(menu.focus);
        true
    }

    pub(super) fn extension_command(&mut self, cmd: &str) -> Result<(), String> {
        if self.extension_busy() {
            return Err("Wait for extension management to finish".into());
        }
        match cmd {
            "workbench.view.extensions" | "workbench.extensions.action.showInstalledExtensions" => {
                self.start_extensions(Job::List, None)
            }
            "workbench.extensions.action.showEnabledExtensions" => {
                self.start_extensions(Job::List, Some(true))
            }
            "workbench.extensions.action.showDisabledExtensions" => {
                self.start_extensions(Job::List, Some(false))
            }
            "workbench.extensions.action.installVSIX"
            | "workbench.extensions.command.installFromVSIX" => {
                self.extension_store()?;
                let paths = vsix_dialog().set_title("Install from VSIX").pick_files();
                self.install_extensions(paths.unwrap_or_default())
            }
            _ => Err("Unknown extension command".into()),
        }
    }

    pub(super) fn install_extensions(&mut self, paths: Vec<PathBuf>) -> Result<(), String> {
        if paths.is_empty() {
            return Ok(());
        }
        self.start_extensions(Job::Install(paths), None)
    }

    fn start_extensions(&mut self, job: Job, enabled: Option<bool>) -> Result<(), String> {
        if self.quit || self.extension_busy() {
            return Err("Cannot start another extension operation".into());
        }
        let store = self.extension_store()?;
        let root = store.root().to_owned();
        let label = job.label();
        let writing = !matches!(job, Job::List | Job::Theme(..));
        self.dismiss_extensions();
        self.dismiss_editor_theme();
        self.extensions.serial = self.extensions.serial.wrapping_add(1);
        let id = self.extensions.serial;
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = cancelled.clone();
        let bus = self.bus.clone();
        thread::Builder::new()
            .name("extension-manager".into())
            .spawn(move || {
                // Always send a result: the app guards exit until the write completes.
                let result = std::panic::catch_unwind(|| job.run(id, &store, &cancel))
                    .unwrap_or_else(|_| Complete {
                        id,
                        listing: Err("Extension worker stopped unexpectedly".into()),
                        changed: 0,
                        errors: Vec::new(),
                        theme: None,
                    });
                bus.post(Message::Extensions(result));
            })
            .map_err(|e| format!("Cannot start extension management · {e}"))?;
        self.extensions.pending = Some(Pending {
            id,
            writing,
            cancelled,
        });
        self.extensions.menu = Some(Menu {
            focus: if self.focus == Focus::Palette {
                Focus::Code
            } else {
                self.focus
            },
            root,
            page: Page::Busy(label),
            enabled,
            filter: String::new(),
            items: Vec::new(),
            errors: Vec::new(),
            actions: Vec::new(),
        });
        self.hide_suggestions();
        self.extension_page(Page::Busy(label));
        Ok(())
    }

    pub(super) fn extension_action(&mut self, serial: u64, index: usize) -> Result<(), String> {
        let Some(menu) = self.extensions.menu.as_ref() else {
            return Ok(());
        };
        if self.quit
            || self.extensions.serial != serial
            || !self.ui.palette.with_untracked(|mode| mode == menu.mode())
            || !self.ui.choices.with_untracked(|rows| {
                rows.get(index)
                    .is_some_and(|row| row.action == Action::Extension(serial, index))
            })
        {
            return Ok(());
        }
        let Some(&action) = menu.actions.get(index) else {
            return Ok(());
        };
        if self.extension_home.as_ref() != Some(&menu.root) {
            self.dismiss_extensions();
            return Err("Extension home changed. Open Extensions again.".into());
        }
        match action {
            Op::Close => {
                self.dismiss_extensions();
            }
            Op::List => self.extension_page(Page::List),
            Op::Install => {
                return self.extension_command("workbench.extensions.action.installVSIX");
            }
            Op::Details(i) => self.extension_page(Page::Details(i)),
            Op::Toggle(i) => {
                return self.start_extensions(Job::Toggle(menu.items[i].clone()), None);
            }
            Op::Confirm(i) => self.extension_page(Page::Confirm(i)),
            Op::Remove(i) => {
                return self.start_extensions(Job::Remove(menu.items[i].clone()), None);
            }
            Op::Update(i) => {
                let item = menu.items[i].clone();
                let title = format!("Update {} from VSIX", item.manifest.id);
                if let Some(path) = vsix_dialog().set_title(title).pick_file() {
                    return self.start_extensions(Job::Update(item, path), None);
                }
            }
            Op::Theme(i, t, kind) => {
                let item = menu.items[i].clone();
                let name = match kind {
                    ThemeKind::Color => &item.manifest.themes[t],
                    ThemeKind::FileIcon => &item.manifest.icon_themes[t],
                    ThemeKind::ProductIcon => &item.manifest.product_icon_themes[t],
                }
                .clone();
                return self.start_extensions(Job::Theme(item, name, kind), None);
            }
            Op::Info => {
                let message = self.ui.choices.with_untracked(|rows| {
                    let row = &rows[index];
                    format!("{} · {}", row.label, row.detail)
                });
                self.status(message);
            }
        }
        Ok(())
    }

    pub(super) fn extensions_complete(&mut self, result: Complete) {
        if self
            .extensions
            .pending
            .as_ref()
            .is_none_or(|p| p.id != result.id)
        {
            return;
        }
        let pending = self.extensions.pending.take().unwrap();
        if self.quit {
            return;
        }
        let visible = !pending.cancelled.load(Ordering::Acquire)
            && self.ui.palette.get_untracked() == "extensionBusy"
            && self
                .extensions
                .menu
                .as_ref()
                .is_some_and(|menu| self.extension_home.as_ref() == Some(&menu.root));
        if result.changed > 0 || (visible && result.theme.is_some()) {
            self.reload_extensions();
        }
        let items = match result.listing {
            Ok(items) => items,
            Err(error) => {
                self.dismiss_extensions();
                self.status(format!("Cannot list extensions · {error}"));
                return;
            }
        };
        if let Some((name, reason)) = result.errors.first() {
            self.status(format!(
                "{} changed · {} failed · {name} · {reason}",
                result.changed,
                result.errors.len()
            ));
        } else if pending.writing {
            self.status(format!("Extension changes completed · {}", result.changed));
        }
        if !visible {
            self.dismiss_extensions();
            return;
        }
        if let Some((owner, directory, id, kind)) = result.theme {
            self.dismiss_extensions();
            if let Err(error) = self.preview_extension_theme(&owner, &directory, &id, kind) {
                self.status(error);
            }
            return;
        }
        let menu = self.extensions.menu.as_mut().unwrap();
        menu.items = items;
        menu.errors = result.errors;
        if !pending.writing {
            menu.filter = self.ui.filter.get_untracked();
        }
        self.extension_page(Page::List);
    }

    fn preview_extension_theme(
        &mut self,
        owner: &str,
        directory: &Path,
        id: &str,
        kind: ThemeKind,
    ) -> Result<(), String> {
        // A duplicate theme ID can belong to a different extension. Verify
        // the selected package and resolved directory before previewing it.
        let pos = kind
            .owned_index(&self.theme_library, owner, directory, id)
            .ok_or_else(|| format!("Theme {id} is unavailable or its ID is already in use"))?;
        self.show_theme_picker(kind)?;
        self.choice = pos;
        self.editor_theme_choices();
        self.reveal_choice();
        Ok(())
    }
}

fn vsix_dialog() -> FileDialog {
    FileDialog::new().add_filter("Visual Studio Code Extension", &["vsix"])
}

#[cfg(test)]
#[path = "extension_manager_tests.rs"]
mod tests;
