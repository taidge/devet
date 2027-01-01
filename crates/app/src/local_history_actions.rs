//! Local History commands, version and resource pickers.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

const PAGE: usize = 80;
const STALE: &str = "Local history changed. Reopen Local History.";
const ACTIONS: &[(&str, &str)] = &[
    ("open", "Open"),
    ("compareWithFile", "Compare with File"),
    ("compareWithPrevious", "Compare with Previous"),
    ("selectForCompare", "Select for Compare"),
    ("compareWithSelected", "Compare with Selected"),
    ("restore", "Restore…"),
    ("rename", "Rename…"),
    ("revealInOS", "Reveal in File Manager"),
    ("delete", "Delete…"),
];

#[derive(Default)]
pub(in crate::app) struct Picker {
    dialog: Option<Dialog>,
    selected: Option<Entry>,
    preview: Option<Preview>,
}

struct Preview {
    entry: Entry,
    title: String,
    snapshot: bool,
}

struct Dialog {
    root: PathBuf,
    page: Page,
    start: usize,
    filter: Option<String>,
    token: u64,
    choices: Vec<Choice>,
}

struct Resource {
    latest: Entry,
    count: usize,
}

enum Page {
    Files(Vec<Resource>, Option<&'static str>),
    Versions(PathBuf, Vec<Entry>, Option<&'static str>),
    Actions(Entry),
    Create(PathBuf),
    Rename(Entry),
}

impl Page {
    fn mode(&self) -> &'static str {
        match self {
            Self::Files(..) => "localHistoryFiles",
            Self::Versions(..) => "localHistoryEntries",
            Self::Actions(_) => "localHistoryActions",
            Self::Create(_) => "localHistoryCreate",
            Self::Rename(_) => "localHistoryRename",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Pick {
    token: u64,
    index: usize,
}

#[derive(Clone)]
enum Choice {
    Files(Option<&'static str>),
    Versions(PathBuf, Option<&'static str>),
    Entry(Entry, Option<&'static str>),
    Create(PathBuf),
    Rename(Entry),
    Page(usize),
    Notice,
}

pub(in crate::app) struct Decision {
    root: PathBuf,
    entries: Vec<Entry>,
    all: bool,
}

fn resources(entries: Vec<Entry>) -> Vec<Resource> {
    // The store returns newest first. Preserve that order, even for files
    // whose names are equal or whose original paths have since disappeared.
    let mut files = Vec::<Resource>::new();
    let mut indices = HashMap::new();
    for entry in entries {
        let index = *indices.entry(entry.path.clone()).or_insert(files.len());
        if index == files.len() {
            files.push(Resource {
                latest: entry,
                count: 1,
            });
        } else {
            files[index].count += 1;
        }
    }
    files
}

fn title(root: &Path, entry: &Entry) -> String {
    format!(
        "{} · {} · {}",
        relative(root, &entry.path),
        entry.source,
        local_date(entry.timestamp)
    )
}

fn usable_name(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= 4096
        && !value.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn normalized(text: &str) -> String {
    text.strip_prefix('\u{feff}')
        .unwrap_or(text)
        .replace("\r\n", "\n")
        .replace('\r', "\n")
}

fn reveal(path: &Path) -> Result<(), String> {
    use std::process::Command;
    // Only open the containing folder. A snapshot may hold executable code.
    #[cfg(windows)]
    let mut cmd = {
        let system = std::env::var_os("SystemRoot").ok_or("Cannot locate Windows Explorer")?;
        let mut cmd = Command::new(PathBuf::from(system).join("explorer.exe"));
        cmd.arg("/select,").arg(path);
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let mut cmd = Command::new("/usr/bin/open");
        cmd.arg("-R").arg(path);
        cmd
    };
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut cmd = {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(path.parent().ok_or("No history folder")?);
        cmd
    };
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

impl Dialog {
    fn rows(&mut self, filter: String, selected: Option<&Entry>) -> Vec<Item> {
        static SERIAL: AtomicU64 = AtomicU64::new(1);
        if self.filter.as_ref().is_some_and(|old| old != &filter) {
            self.start = 0;
        }
        self.token = SERIAL.fetch_add(1, Ordering::Relaxed);
        self.choices.clear();
        let query = filter.trim().to_lowercase();
        let matches = |label: &str, detail: &str| {
            query.is_empty()
                || label.to_lowercase().contains(&query)
                || detail.to_lowercase().contains(&query)
        };
        let mut items = vec![];
        let mut add = |label: String, detail: String, icon: &str, choice: Choice| {
            let pick = Pick {
                token: self.token,
                index: items.len(),
            };
            self.choices.push(choice);
            items.push(Item {
                label,
                detail,
                icon: icon.into(),
                action: Action::LocalPick(pick),
                depth: 0,
                active: false,
            });
        };
        if self.start > 0 {
            add(
                "Previous Page".into(),
                String::new(),
                "command",
                Choice::Page(self.start.saturating_sub(PAGE)),
            );
        }
        let mut count = 0;
        let mut back = None;
        match &self.page {
            Page::Files(files, op) => {
                for file in files {
                    let entry = &file.latest;
                    let label = name(&entry.path);
                    let detail = format!(
                        "{} · {} · {}",
                        relative(&self.root, &entry.path),
                        file.count,
                        local_date(entry.timestamp)
                    );
                    if !matches(&label, &detail) {
                        continue;
                    }
                    count += 1;
                    if count <= self.start {
                        continue;
                    }
                    if count > self.start + PAGE {
                        break;
                    }
                    add(
                        label.clone(),
                        detail,
                        ui::icon(&label),
                        Choice::Versions(entry.path.clone(), *op),
                    );
                }
            }
            Page::Versions(path, entries, op) => {
                for entry in entries {
                    let detail = format!(
                        "{} · {}",
                        local_date(entry.timestamp),
                        relative(&self.root, path)
                    );
                    if !matches(&entry.source, &detail) {
                        continue;
                    }
                    count += 1;
                    if count <= self.start {
                        continue;
                    }
                    if count > self.start + PAGE {
                        break;
                    }
                    add(
                        entry.source.clone(),
                        detail,
                        "term-history",
                        Choice::Entry(entry.clone(), *op),
                    );
                }
                back = Some(("All Files", Choice::Files(*op)));
            }
            Page::Actions(entry) => {
                for &(id, label) in ACTIONS {
                    if id == "compareWithSelected" && selected.is_none_or(|other| other == entry) {
                        continue;
                    }
                    let detail = if id == "compareWithSelected" {
                        title(&self.root, selected.unwrap())
                    } else {
                        title(&self.root, entry)
                    };
                    if matches(label, id) {
                        add(
                            label.into(),
                            detail,
                            "command",
                            Choice::Entry(entry.clone(), Some(id)),
                        );
                    }
                }
                back = Some(("Other Versions", Choice::Versions(entry.path.clone(), None)));
            }
            Page::Create(path) => {
                add(
                    "Create Entry".into(),
                    relative(&self.root, path),
                    "term-history",
                    Choice::Create(path.clone()),
                );
            }
            Page::Rename(entry) => {
                add(
                    "Rename Entry".into(),
                    title(&self.root, entry),
                    "term-history",
                    Choice::Rename(entry.clone()),
                );
            }
        }
        if count > self.start + PAGE {
            add(
                "Next Page".into(),
                String::new(),
                "command",
                Choice::Page(self.start + PAGE),
            );
        }
        if let Some((label, action)) = back
            && query.is_empty()
        {
            add(label.into(), String::new(), "command", action);
        }
        if items.is_empty() {
            self.choices.push(Choice::Notice);
            items.push(Item {
                label: "No matching local history".into(),
                detail: String::new(),
                icon: "term-history".into(),
                action: Action::LocalPick(Pick {
                    token: self.token,
                    index: 0,
                }),
                depth: 0,
                active: false,
            });
        }
        self.filter = Some(filter);
        items
    }
}

impl App {
    pub(in crate::app) fn dismiss_local_picker(&mut self) {
        self.local.picker.dialog = None;
    }

    pub(in crate::app) fn clear_local_preview(&mut self) {
        self.local.picker.preview = None;
    }

    fn show_local_page(&mut self, page: Page) {
        let value = match &page {
            Page::Rename(entry) => entry.source.clone(),
            _ => String::new(),
        };
        self.choice = 0;
        set(self.ui.palette, page.mode().into());
        set(self.ui.filter, value);
        self.local.picker.dialog = Some(Dialog {
            root: self.root.clone(),
            page,
            start: 0,
            token: 0,
            filter: None,
            choices: vec![],
        });
        self.local_choices();
        self.focus(Focus::Palette);
    }

    pub(in crate::app) fn local_choices(&mut self) -> bool {
        let Some(dialog) = &mut self.local.picker.dialog else {
            return false;
        };
        if !self.ui.palette.with_untracked(|p| p == dialog.page.mode()) {
            return false;
        }
        if dialog.root != self.root {
            self.dismiss_local_picker();
            set(self.ui.palette, String::new());
            set(self.ui.choices, vec![]);
            self.focus(Focus::Code);
            return true;
        }
        let filter = self.ui.filter.get_untracked();
        let mut rows = if dialog.filter.as_ref() == Some(&filter) {
            self.ui.choices.get_untracked()
        } else {
            dialog.rows(filter, self.local.picker.selected.as_ref())
        };
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        for (index, row) in rows.iter_mut().enumerate() {
            row.active = index == self.choice;
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    fn local_files(&mut self, op: Option<&'static str>) -> Result<(), String> {
        let files = resources(self.local_archive()?.all()?);
        if files.is_empty() {
            return Err("No local history in this workspace".into());
        }
        self.show_local_page(Page::Files(files, op));
        Ok(())
    }

    fn local_versions(&mut self, path: PathBuf, op: Option<&'static str>) -> Result<(), String> {
        let entries = self.local_archive()?.entries(&path)?;
        if entries.is_empty() {
            return Err(format!("No local history for {}", name(&path)));
        }
        self.show_local_page(Page::Versions(path, entries, op));
        Ok(())
    }

    pub(in crate::app) fn local_entry_actions(&mut self, entry: Entry) -> Result<(), String> {
        self.local_archive()?.location(&entry)?;
        self.show_local_page(Page::Actions(entry));
        Ok(())
    }

    pub(in crate::app) fn local_command(&mut self, action: &str) -> Result<(), String> {
        let active = self
            .tabs
            .current()
            .and_then(|doc| doc.path.clone())
            .filter(|p| p.starts_with(&self.root) && p != &self.root);
        match action {
            "restoreViaPicker" => self.local_files(None),
            "deleteAll" => {
                let entries = self.local_archive()?.all()?;
                self.local_delete_review(entries, true)
            }
            "create" => {
                let path = active.ok_or("Open a saved workspace file first")?;
                self.local_archive()?;
                self.show_local_page(Page::Create(path));
                Ok(())
            }
            "restoreViaEditor" => {
                let preview = self
                    .local
                    .picker
                    .preview
                    .as_ref()
                    .filter(|preview| {
                        if preview.snapshot {
                            self.history_snapshot_open()
                                && self.ui.snapshot.title.get_untracked() == preview.title
                        } else {
                            self.diff_open()
                                && !self.snapshot_open()
                                && !self.merge_open()
                                && self.ui.scm.title.get_untracked() == preview.title
                        }
                    })
                    .ok_or("Open a Local History entry or comparison first")?;
                self.local_restore_request(preview.entry.clone())
            }
            _ => {
                let op = if action == "show" {
                    None
                } else {
                    Some(
                        ACTIONS
                            .iter()
                            .find(|(id, _)| *id == action)
                            .ok_or("Unknown Local History command")?
                            .0,
                    )
                };
                if let Some(path) = active {
                    self.local_versions(path, op)
                } else {
                    self.local_files(op)
                }
            }
        }
    }

    pub(in crate::app) fn local_pick(&mut self, pick: Pick) -> Result<(), String> {
        let dialog = self.local.picker.dialog.as_mut().ok_or(STALE)?;
        if dialog.root != self.root
            || pick.token != dialog.token
            || !self.ui.palette.with_untracked(|p| p == dialog.page.mode())
            || dialog.filter.as_ref() != Some(&self.ui.filter.get_untracked())
        {
            return Err(STALE.into());
        }
        let choice = dialog.choices.get(pick.index).cloned().ok_or(STALE)?;
        let input = self.ui.filter.get_untracked();
        match choice {
            Choice::Notice => return Ok(()),
            Choice::Page(start) => {
                dialog.start = start;
                dialog.filter = None;
                self.choice = usize::from(start > 0);
                self.local_choices();
                return Ok(());
            }
            Choice::Create(_) | Choice::Rename(_) if !usable_name(&input) => {
                return Err("Enter a single-line name of up to 4096 bytes".into());
            }
            _ => {}
        }
        self.dismiss_local_picker();
        set(self.ui.palette, String::new());
        set(self.ui.filter, String::new());
        set(self.ui.choices, vec![]);
        if self.focus == Focus::Palette {
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
        }
        match choice {
            Choice::Files(op) => self.local_files(op),
            Choice::Versions(path, op) => self.local_versions(path, op),
            Choice::Entry(entry, None) => self.local_entry_actions(entry),
            Choice::Entry(entry, Some(op)) => self.local_entry_command(entry, op),
            Choice::Create(path) => {
                if self.tabs.current().and_then(|doc| doc.path.as_ref()) != Some(&path) {
                    return Err(STALE.into());
                }
                self.local_create(&path, &input)?;
                self.status("Created local history entry");
                Ok(())
            }
            Choice::Rename(old) => {
                let new = self.local_archive()?.rename(&old, &input)?;
                if self.local.picker.selected.as_ref() == Some(&old) {
                    self.local.picker.selected = Some(new.clone());
                }
                if let Some(preview) = &mut self.local.picker.preview
                    && preview.entry == old
                {
                    preview.entry = new;
                }
                self.refresh_timeline();
                self.status("Renamed local history entry");
                Ok(())
            }
            Choice::Page(_) | Choice::Notice => unreachable!(),
        }
    }

    fn local_entry_command(&mut self, entry: Entry, op: &str) -> Result<(), String> {
        if op == "restore" {
            return self.local_restore_request(entry);
        }
        let archive = self.local_archive()?;
        match op {
            "rename" => {
                archive.location(&entry)?;
                self.show_local_page(Page::Rename(entry));
            }
            "delete" => {
                archive.location(&entry)?;
                self.local_delete_review(vec![entry], false)?;
            }
            "revealInOS" => reveal(&archive.location(&entry)?)?,
            "selectForCompare" => {
                archive.location(&entry)?;
                self.status(format!(
                    "Selected for comparison · {}",
                    title(&self.root, &entry)
                ));
                self.local.picker.selected = Some(entry);
            }
            "open" | "compareWithFile" | "compareWithSelected" | "compareWithPrevious" => {
                let text = normalized(&archive.read(&entry)?);
                let label = title(&self.root, &entry);
                let pair = match op {
                    "compareWithFile" => {
                        // Open documents may contain changes which haven't reached disk.
                        let (current, kind) = if let Some(doc) = self
                            .tabs
                            .docs
                            .iter()
                            .find(|doc| doc.path.as_ref() == Some(&entry.path))
                        {
                            (
                                doc.text.clone(),
                                if doc.dirty() {
                                    "Editor (modified)"
                                } else {
                                    "Editor"
                                },
                            )
                        } else {
                            workspace::ops::check_resource(&self.root, &entry.path)?;
                            (normalized(&workspace::read(&entry.path)?), "Disk")
                        };
                        Some((
                            format!("{label} → {kind}"),
                            compare::compare_text(&text, &current)?,
                        ))
                    }
                    "compareWithPrevious" | "compareWithSelected" => {
                        let other = if op == "compareWithPrevious" {
                            let entries = archive.entries(&entry.path)?;
                            let index = entries.iter().position(|e| e == &entry).ok_or(STALE)?;
                            entries.get(index + 1).cloned()
                        } else {
                            let selected = self
                                .local
                                .picker
                                .selected
                                .clone()
                                .filter(|other| *other != entry)
                                .ok_or("Select a different history entry to compare first")?;
                            Some(selected)
                        };
                        // The oldest entry has no predecessor. Open it read-only.
                        if let Some(other) = other {
                            let before = normalized(&archive.read(&other)?);
                            Some((
                                format!("{} → {label}", title(&self.root, &other)),
                                compare::compare_text(&before, &text)?,
                            ))
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                // Do not let an old editor-vs-disk comparison replace the new view.
                self.comparison += 1;
                self.leave_terminal_editor();
                let snapshot = pair.is_none();
                let title = if let Some((label, patch)) = pair {
                    self.text_diff(label.clone(), patch);
                    label
                } else {
                    self.open_history_snapshot(label, text);
                    self.ui.snapshot.title.get_untracked()
                };
                self.local.picker.preview = Some(Preview {
                    entry,
                    title,
                    snapshot,
                });
            }
            _ => return Err("Unknown Local History action".into()),
        }
        Ok(())
    }

    fn local_delete_review(&mut self, entries: Vec<Entry>, all: bool) -> Result<(), String> {
        let first = entries
            .first()
            .ok_or("No local history in this workspace")?;
        let (action, detail) = if all {
            let count = entries
                .iter()
                .map(|e| &e.path)
                .collect::<HashSet<_>>()
                .len();
            (
                "Delete All",
                format!(
                    "Workspace · {}\n{} entries across {} files",
                    self.root.display(),
                    entries.len(),
                    count
                ),
            )
        } else {
            ("Delete", title(&self.root, first))
        };
        let decision = Decision {
            root: self.root.clone(),
            entries,
            all,
        };
        self.review(Review::LocalHistory(decision), action,
            format!("Delete local history?\n{detail}\n\nThis cannot be undone. Workspace files will not be changed."));
        Ok(())
    }

    pub(in crate::app) fn local_decide(&mut self, decision: Decision) -> Result<(), String> {
        let Decision { root, entries, all } = decision;
        if self.root != root || entries.is_empty() || self.files.busy || self.git_writing() {
            return Err(STALE.into());
        }
        let archive = self.local_archive()?;
        if all && archive.all()? != entries {
            return Err(STALE.into());
        }
        archive.remove(&entries)?;
        if self
            .local
            .picker
            .selected
            .as_ref()
            .is_some_and(|e| entries.contains(e))
        {
            self.local.picker.selected = None;
        }
        if self
            .local
            .picker
            .preview
            .as_ref()
            .is_some_and(|p| entries.contains(&p.entry))
        {
            self.clear_local_preview();
        }
        self.refresh_timeline();
        self.status(if all {
            "Deleted workspace local history"
        } else {
            "Deleted local history entry"
        });
        Ok(())
    }
}

#[cfg(test)]
#[path = "local_history_action_tests.rs"]
mod tests;
