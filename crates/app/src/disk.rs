//! Native file monitoring. Results never overwrite dirty documents or a
//! newer save. Coalesce notifications while a read is in progress.
use super::*;

#[path = "disk_moves.rs"]
mod moves;

#[derive(Default)]
pub(super) struct Monitor {
    moves: moves::Tracker,
    watcher: Option<workspace::Watcher>,
    profile: Option<workspace::Watcher>,
    epoch: u64,
    sequence: u64,
    reading: Option<u64>,
    again: bool,
    alerts: HashMap<u64, &'static str>,
}
pub(super) struct Reading {
    id: u64,
    path: PathBuf,
    result: Result<String, &'static str>,
}
impl Monitor {
    pub(super) fn saved(&mut self, id: u64) {
        self.moves.saved(id);
        self.alerts.remove(&id);
        self.sequence += 1;
        if self.reading.is_some() {
            self.again = true;
        }
    }
    pub(super) fn tab_title(&self, doc: &Document) -> String {
        match self.alerts.get(&doc.id) {
            Some(alert) => format!("{} ({alert})", doc.title),
            None => doc.title.clone(),
        }
    }
    pub(super) fn missing(&self, id: u64) -> bool {
        self.alerts.get(&id) == Some(&"deleted")
    }
}

impl App {
    pub(super) fn start_monitor(&mut self) {
        self.disk.epoch += 1;
        self.disk.sequence += 1;
        self.disk.reading = None;
        self.disk.again = false;
        self.disk.watcher = None;
        self.disk.profile = None;
        self.disk.moves = moves::Tracker::default();
        self.sync_disk_paths();
        if cfg!(test) {
            return;
        }
        self.install_monitor();
    }

    #[cfg(test)]
    pub(super) fn test_start_monitor(&mut self) {
        self.start_monitor();
        self.install_monitor();
        assert!(
            self.disk.watcher.is_some(),
            "{}",
            self.ui.status.get_untracked()
        );
    }

    pub(super) fn ensure_test_monitor(&mut self) -> Result<(), String> {
        if self.disk.watcher.is_none() {
            self.install_monitor();
        }
        self.disk
            .watcher
            .as_ref()
            .map(|_| ())
            .ok_or_else(|| "Cannot watch test inputs in this workspace".into())
    }

    fn install_monitor(&mut self) {
        if let Some(settings) = self.user_settings.clone()
            && let Some(dir) = settings.parent().map(Path::to_owned)
        {
            let bus = self.bus.clone();
            let languages = dir.join("languages.json");
            let watch = std::fs::create_dir_all(&dir)
                .map_err(|e| e.to_string())
                .and_then(|()| {
                    workspace::Watcher::start_directory(&dir, move |batch| {
                        if batch.rescan
                            || batch.paths.contains(&settings)
                            || batch.paths.contains(&languages)
                        {
                            bus.post(Message::LanguageSettings);
                        }
                    })
                });
            match watch {
                Ok(w) => self.disk.profile = Some(w),
                Err(e) => self.status(format!("Language settings watcher unavailable · {e}")),
            }
        }
        let (epoch, bus) = (self.disk.epoch, self.bus.clone());
        match workspace::Watcher::start(&self.root, move |batch| {
            bus.post(Message::Disk(epoch, batch))
        }) {
            Ok(w) => self.disk.watcher = Some(w),
            Err(e) => self.status(format!("File watcher unavailable · {e}")),
        }
    }

    pub(super) fn disk_changed(&mut self, epoch: u64, batch: workspace::DiskEvents) {
        if epoch != self.disk.epoch || self.quit {
            return;
        }
        // Record the change even while Git or Explorer is writing. The
        // controller waits for the writer to finish before starting Cargo.
        self.continuous_changes(&batch);
        if self.files.busy || self.git_writing() {
            return;
        }
        let moved = self.follow_moves(&batch);
        if batch.structure || moved {
            self.refresh_index();
        }
        if batch.rescan
            || batch
                .paths
                .contains(&self.root.join(".vscode/settings.json"))
            || batch.paths.contains(&self.root.join(".vscode"))
        {
            self.reload_terminal_settings();
            self.reload_editor_settings();
        }
        if !batch.paths.is_empty() || batch.rescan {
            self.update_hits();
            if moved
                || batch.rescan
                || self.tabs.docs.iter().any(|d| {
                    d.path.as_deref().is_some_and(|p| {
                        p.ancestors().any(|ancestor| batch.paths.contains(ancestor))
                    })
                })
            {
                self.check_disk();
            }
        }
        if (batch.git || self.panel == "scm")
            && !self.diff_open()
            && self.ui.palette.get_untracked().is_empty()
        {
            let _ = self.scm_cmd(if batch.repositories {
                "gitRescan"
            } else {
                "gitRefresh"
            });
        } else if batch.git {
            self.scm_badge_refresh(&[]);
        } else if !batch.paths.is_empty() {
            self.scm_badge_paths(batch.paths.iter().map(PathBuf::as_path));
        }
    }

    pub(super) fn check_disk(&mut self) {
        if self.files.busy || self.git_writing() || self.quit {
            return;
        }
        if self.disk.reading.is_some() {
            self.disk.again = true;
            return;
        }
        self.sync_disk_paths();
        let paths: Vec<_> = self
            .tabs
            .docs
            .iter()
            .filter_map(|d| Some((d.id, d.path.clone()?)))
            .collect();
        if paths.is_empty() {
            return;
        }
        self.disk.sequence += 1;
        let id = self.disk.sequence;
        self.disk.reading = Some(id);
        let bus = self.bus.clone();
        thread::spawn(move || {
            let readings = paths
                .into_iter()
                .map(|(id, path)| {
                    let result = workspace::read(&path).map_err(|_| {
                        if matches!(path.try_exists(), Ok(false)) {
                            "deleted"
                        } else {
                            "unreadable"
                        }
                    });
                    Reading { id, path, result }
                })
                .collect();
            bus.post(Message::Loaded(id, readings));
        });
    }

    pub(super) fn replace_disk_content(&mut self, id: u64, raw: &str) {
        let Some(doc) = self.tabs.docs.iter().find(|d| d.id == id) else {
            return;
        };
        let (row, col) = self.editors.get(&id).map_or((1, 1), |ed| ed.cursor(doc));
        let (top, left, wrap) = self
            .editors
            .get(&id)
            .map_or((0, 0, None), |ed| (ed.top, ed.left, ed.wrap_override()));
        self.tabs.revert(id, raw);
        let doc = self.tabs.docs.iter().find(|d| d.id == id).unwrap();
        let mut ed = Editor::default();
        ed.jump(doc, row, col, false);
        ed.set_wrap_override(wrap);
        self.editor_options.for_doc(doc).apply(
            &mut ed,
            doc,
            viewport::columns(self.bounds.width, !self.minimap_hidden),
        );
        ed.top = top.min(ed.row_count(doc).saturating_sub(1));
        ed.left = left.min(doc.text.len() * 4);
        self.editors.insert(id, ed);
        if self.tabs.active == Some(id) {
            set(
                self.ui.format,
                format!(
                    "UTF-8{}     {}",
                    if doc.has_bom() { " BOM" } else { "" },
                    doc.line_ending()
                ),
            );
        }
    }
    pub(super) fn disk_loaded(&mut self, sequence: u64, readings: Vec<Reading>) {
        if self.disk.reading != Some(sequence) {
            return;
        }
        self.disk.reading = None;
        if self.disk.sequence == sequence && !self.files.busy && !self.git_writing() {
            let mut replaced = false;
            let mut changed = false;
            let mut warning = None;
            for Reading { id, path, result } in readings {
                let Some(d) = self
                    .tabs
                    .docs
                    .iter()
                    .find(|d| d.id == id && d.path.as_ref() == Some(&path))
                else {
                    continue;
                };
                let reason = match result {
                    Ok(data) if d.original() == data => None,
                    Ok(_) if d.dirty() => Some("changed"),
                    Ok(data) => {
                        self.replace_disk_content(id, &data);
                        replaced = true;
                        None
                    }
                    Err(alert) => Some(alert),
                };
                if reason.is_none() {
                    self.disk.moves.loaded(id);
                }
                let previous = self.disk.alerts.remove(&id);
                if let Some(alert) = reason {
                    self.disk.alerts.insert(id, alert);
                    if previous != reason {
                        warning =
                            Some(format!("{} {alert} on disk · local copy kept", name(&path)));
                    }
                }
                changed |= previous != reason;
            }
            if replaced {
                self.update_hits();
                self.comparison += 1;
                self.hide_suggestions();
                self.sync_documents();
                self.mark_active();
                self.render(false);
                if !self.ui.find_mode.get_untracked().is_empty() {
                    self.count_matches();
                }
            }
            if changed || replaced {
                self.labels();
            }
            if let Some(message) = warning {
                self.status(message)
            } else if replaced {
                self.status("Reloaded external changes")
            }
        }
        if std::mem::take(&mut self.disk.again) {
            self.check_disk();
        }
    }
}

#[cfg(test)]
#[path = "disk_moves_tests.rs"]
mod move_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn deliver(app: &mut App, id: u64, path: &Path, value: Result<&str, &'static str>) {
        app.disk.sequence += 1;
        app.disk.reading = Some(app.disk.sequence);
        app.disk_loaded(
            app.disk.sequence,
            vec![Reading {
                id,
                path: path.to_owned(),
                result: value.map(str::to_owned),
            }],
        );
    }

    #[test]
    fn reload_preserves_view_and_never_clobbers_local_edits() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("buffer.txt");
        let window = WindowApp::new();
        let mut app = create(&window, temp.path());
        let id = app.tabs.open(path.clone(), "first\nsecond".into());
        app.show(Some((2, 3)));
        app.pane_command("split");
        deliver(&mut app, id, &path, Ok("first\r\nSECOND"));
        assert_eq!(app.tabs.current().unwrap().text, "first\nSECOND");
        assert_eq!(app.ui.cursor.get_untracked(), "Ln 2, Col 3");
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "!");
        let edited = doc.text.clone();
        deliver(&mut app, id, &path, Ok("external"));
        assert_eq!(app.tabs.current().unwrap().text, edited);
        assert_eq!(app.disk.alerts[&id], "changed");
        deliver(&mut app, id, &path, Err("deleted"));
        assert!(app.disk.missing(id));
        assert_eq!(app.tabs.current().unwrap().text, edited);
        assert!(app.tabs.current().unwrap().dirty());
    }

    #[test]
    fn previous_workspace_and_late_reads_do_not_revert_a_save() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("data.txt");
        let win = WindowApp::new();
        let mut app = create(&win, temp.path());
        let id = app.tabs.open(path.clone(), "latest".into());
        app.disk.reading = Some(0);
        app.disk.saved(id);
        app.disk.again = false;
        app.disk_loaded(
            0,
            vec![Reading {
                id,
                path,
                result: Ok("old".into()),
            }],
        );
        assert_eq!(app.tabs.current().unwrap().text, "latest");
        app.disk_changed(
            100,
            workspace::DiskEvents {
                structure: true,
                ..Default::default()
            },
        );
        assert_eq!(app.index_version, 0);
    }
}
