//! Keep archive writes ordered across Save All, moves and immediate exit.
//! Explicit version actions wait for queued saves. Timeline reads do not.
use super::*;
use devet_storage::local_history::{Archive, Entry, Limits};
use std::time::{SystemTime, UNIX_EPOCH};
#[path = "local_history_actions.rs"]
mod actions;
#[path = "local_history_restore.rs"]
mod restore;
pub(super) use actions::Decision;
pub use actions::Pick;
pub(super) use restore::Restore;

type Work = Box<dyn FnOnce() + Send>;
struct Writer {
    tx: Option<mpsc::SyncSender<Work>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Writer {
    fn new() -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel::<Work>(16);
        let handle = thread::Builder::new()
            .name("devet-local-history".into())
            .spawn(move || {
                for task in rx {
                    task();
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx: Some(tx),
            handle: Some(handle),
        })
    }
    fn submit(&self, task: impl FnOnce() + Send + 'static) -> Result<(), String> {
        self.tx
            .as_ref()
            .unwrap()
            .send(Box::new(task))
            .map_err(|_| "Local history worker stopped".to_owned())
    }
    fn flush(&self) -> Result<(), String> {
        let (tx, rx) = mpsc::channel();
        self.submit(move || {
            let _ = tx.send(());
        })?;
        rx.recv().map_err(|_| "Cannot flush local history".into())
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[derive(Default)]
pub(super) struct LocalHistory {
    pub(super) picker: actions::Picker,
    writer: Option<Writer>,
    generation: u64,
    watched: u64,
    file: Option<PathBuf>,
}

pub(super) enum Update {
    Failed(PathBuf, String),
    Paths(PathBuf, u64, Result<Vec<PathBuf>, String>),
    Entries(PathBuf, u64, Result<Vec<Entry>, String>),
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

fn local_date(timestamp: i64) -> String {
    jiff::Timestamp::from_millisecond(timestamp)
        .map(|t| t.strftime("%Y-%m-%d %H:%M:%S UTC").to_string())
        .unwrap_or_else(|_| timestamp.to_string())
}

struct Policy {
    limits: Limits,
    enabled: bool,
    size: usize,
    exclude: globset::GlobSet,
}
impl Policy {
    fn read(root: &Path, user: Option<&Path>) -> Result<Self, String> {
        let mut map = user
            .map(devet_config::settings::load_file)
            .transpose()?
            .unwrap_or_default();
        let mut settings = devet_config::settings::load(root)?;
        let mut excludes = map
            .remove("workbench.localHistory.exclude")
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default();
        if let Some(override_map) = settings
            .remove("workbench.localHistory.exclude")
            .and_then(|v| v.as_object().cloned())
        {
            excludes.extend(override_map);
        }
        map.extend(settings);
        let mut builder = globset::GlobSetBuilder::new();
        for (pattern, active) in excludes {
            if active.as_bool() != Some(true) {
                continue;
            }
            let glob = globset::GlobBuilder::new(&pattern.replace('\\', "/"))
                .literal_separator(true)
                .case_insensitive(cfg!(windows))
                .build()
                .map_err(|e| e.to_string())?;
            builder.add(glob);
        }
        let number = |key: &str, default: f64| {
            map.get(key)
                .and_then(|v| v.as_f64())
                .unwrap_or(default)
                .max(0.)
        };
        let limits = Limits {
            max_entries: number("workbench.localHistory.maxFileEntries", 50.) as usize,
            merge_ms: (number("workbench.localHistory.mergeWindow", 10.) * 1000.) as u64,
        };
        Ok(Self {
            enabled: map
                .get("workbench.localHistory.enabled")
                .and_then(|v| v.as_bool())
                != Some(false),
            limits,
            size: (number("workbench.localHistory.maxFileSize", 256.) * 1024.) as usize,
            exclude: builder.build().map_err(|e| e.to_string())?,
        })
    }
    fn tracks(&self, root: &Path, path: &Path, size: usize) -> bool {
        self.enabled
            && self.limits.max_entries > 0
            && size <= self.size
            && size <= 2 * 1024 * 1024
            && path.strip_prefix(root).is_ok_and(|relative| {
                !relative.as_os_str().is_empty()
                    && !self.exclude.is_match(relative)
                    && !self.exclude.is_match(path)
            })
    }
}

impl App {
    fn archive(&self) -> Result<Archive, String> {
        self.store
            .as_ref()
            .map(|s| s.local_history(&self.root))
            .ok_or_else(|| "Local history is unavailable with session storage disabled".into())
    }
    pub(super) fn local_archive(&self) -> Result<Archive, String> {
        if let Some(worker) = &self.local.writer {
            worker.flush()?;
        }
        self.archive()
    }
    fn local_task(&mut self, task: impl FnOnce() + Send + 'static) {
        if self.local.writer.is_none() {
            match Writer::new() {
                Ok(writer) => self.local.writer = Some(writer),
                Err(error) => {
                    self.status(error);
                    return;
                }
            }
        }
        if let Err(error) = self.local.writer.as_ref().unwrap().submit(task) {
            self.status(error);
        }
    }

    pub(super) fn reset_local_history(&mut self) {
        self.local.picker = Default::default();
        self.local.file = None;
        self.local.generation += 1;
        self.local.watched += 1;
        set(self.ui.timeline.rows, vec![]);
        set(self.ui.timeline.title, String::new());
        set(self.ui.timeline.note, "Select a file".to_owned());
        self.watch_archive();
    }
    fn watch_archive(&mut self) {
        let Ok(archive) = self.archive() else { return };
        self.local.watched += 1;
        let (root, bus, id) = (self.root.clone(), self.bus.clone(), self.local.watched);
        self.local_task(move || {
            let paths = archive.paths();
            bus.post(Message::Local(Update::Paths(root, id, paths)));
        });
    }
    pub(super) fn record_local_save(&mut self, path: &Path, content: String) {
        if !path.starts_with(&self.root) {
            return;
        }
        let Ok(archive) = self.archive() else { return };
        let (path, root, user, bus, time) = (
            path.to_owned(),
            self.root.clone(),
            self.user_settings.clone(),
            self.bus.clone(),
            now(),
        );
        self.local_task(move || {
            let result = Policy::read(&root, user.as_deref()).and_then(|policy| {
                if policy.tracks(&root, &path, content.len()) {
                    archive.add(&path, &content, "File Saved", time, policy.limits)?;
                }
                Ok(())
            });
            if let Err(error) = result {
                bus.post(Message::Local(Update::Failed(root, error)));
            }
        });
        self.refresh_timeline();
    }
    pub(super) fn move_local_history(&mut self, from: &Path, to: &Path) {
        let Ok(archive) = self.archive() else { return };
        let (from, to, root, user, bus) = (
            from.to_owned(),
            to.to_owned(),
            self.root.clone(),
            self.user_settings.clone(),
            self.bus.clone(),
        );
        self.local_task(move || {
            let result = match Policy::read(&root, user.as_deref()) {
                Ok(policy) => archive.relocate_with(
                    &from,
                    &to,
                    policy.limits.max_entries.max(1),
                    now(),
                    |new_path| {
                        if !policy.tracks(&root, new_path, 0) {
                            return None;
                        }
                        workspace::ops::check_resource(&root, new_path).ok()?;
                        let text = workspace::read(new_path).ok()?;
                        policy.tracks(&root, new_path, text.len()).then_some(text)
                    },
                ),
                // Invalid settings must not strand existing history at an
                // obsolete path. Skip new snapshots and keep old entries.
                Err(_) => archive.relocate(&from, &to, usize::MAX),
            };
            if let Err(error) = result {
                bus.post(Message::Local(Update::Failed(root, error)));
            }
        });
        self.refresh_timeline();
    }

    pub(super) fn local_create(&mut self, path: &Path, source: &str) -> Result<Entry, String> {
        if self.files.busy || self.git_writing() {
            return Err("Workspace busy".into());
        }
        workspace::ops::check_resource(&self.root, path)?;
        let body = workspace::read(path)?;
        let policy = Policy::read(&self.root, self.user_settings.as_deref())?;
        if !policy.tracks(&self.root, path, body.len()) {
            return Err("File excluded by local history settings".into());
        }
        let archive = self.local_archive()?;
        let entry = archive.add(
            path,
            &body,
            source,
            now(),
            Limits {
                merge_ms: 0,
                ..policy.limits
            },
        )?;
        self.refresh_timeline();
        Ok(entry)
    }
    fn refresh_timeline(&mut self) {
        self.watch_archive();
        self.sync_timeline(true);
    }
    pub(super) fn sync_timeline(&mut self, force: bool) {
        let file = self
            .tabs
            .current()
            .and_then(|d| d.path.as_ref())
            .filter(|p| p.starts_with(&self.root))
            .cloned();
        if !force && self.local.file == file {
            return;
        }
        self.local.file = file.clone();
        self.local.generation += 1;
        let ui = self.ui.timeline;
        set(ui.rows, Vec::new());
        set(ui.title, file.as_deref().map(name).unwrap_or_default());
        set(ui.note, "Select a workspace file".to_owned());
        let Some(file) = file else { return };
        if !ui.open.get_untracked() {
            return;
        }
        let Ok(archive) = self.archive() else {
            set(ui.note, "Storage disabled".into());
            return;
        };
        set(ui.note, "Loading history…".to_owned());
        let (root, id, bus) = (self.root.clone(), self.local.generation, self.bus.clone());
        self.local_task(move || {
            bus.post(Message::Local(Update::Entries(
                root,
                id,
                archive.entries(&file),
            )));
        });
    }
    pub(super) fn local_update(&mut self, update: Update) {
        match update {
            Update::Failed(root, error) if root == self.root => {
                self.status(format!("Local History · {error}"))
            }
            Update::Paths(root, id, paths) if root == self.root && id == self.local.watched => {
                match paths {
                    Ok(paths) => self.track_history_paths(paths),
                    Err(error) => self.status(format!("Local History · {error}")),
                }
            }
            Update::Entries(root, id, result)
                if root == self.root && id == self.local.generation =>
            {
                let ui = self.ui.timeline;
                let entries = match result {
                    Ok(entries) => entries,
                    Err(error) => {
                        set(ui.note, error);
                        return;
                    }
                };
                set(
                    ui.note,
                    if entries.is_empty() {
                        "No saved versions".into()
                    } else {
                        String::new()
                    },
                );
                let rows = entries
                    .into_iter()
                    .map(|entry| Item {
                        label: entry.source.clone(),
                        detail: local_date(entry.timestamp),
                        depth: 0,
                        active: false,
                        icon: "history".into(),
                        action: Action::Timeline(id, entry),
                    })
                    .collect();
                set(ui.rows, rows);
            }
            _ => {}
        }
    }
    pub(super) fn timeline_entry(&mut self, id: u64, entry: Entry) -> Result<(), String> {
        if id != self.local.generation
            || !self.ui.timeline.open.get_untracked()
            || self.local.file.as_ref() != Some(&entry.path)
            || self.tabs.current().and_then(|d| d.path.as_ref()) != Some(&entry.path)
        {
            return Err("Timeline changed · select the version again".into());
        }
        self.local_entry_actions(entry)
    }
}

#[cfg(test)]
#[path = "local_history_tests.rs"]
mod tests;
