//! Pin both sides of a restoration. A review never authorizes a newer
//! archive entry, an edit in another pane, or a changed on-disk target.
use super::*;

#[derive(PartialEq)]
struct Buffer {
    id: u64,
    revision: u64,
    dirty: bool,
    contents: String,
}

pub(in crate::app) struct Restore {
    root: PathBuf,
    entry: Entry,
    text: String,
    disk: Option<String>,
    buffer: Option<Buffer>,
}

fn current(root: &Path, path: &Path) -> Result<Option<String>, String> {
    workspace::ops::check_resource(root, path)?;
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.to_string()),
        Ok(_) => workspace::read(path).map(Some),
    }
}

fn write(root: &Path, path: &Path, text: &str, expected: Option<&str>) -> Result<(), String> {
    let mut missing = Vec::new();
    for parent in path.ancestors().skip(1) {
        if parent == root || parent.is_dir() {
            break;
        }
        missing.push(parent);
    }
    // Create only the previously verified missing parents. Never follow a
    // replacement link or clobber a concurrent creation.
    for folder in missing.iter().rev() {
        workspace::ops::check_resource(root, folder)?;
        std::fs::create_dir(folder).map_err(|e| e.to_string())?;
    }
    workspace::ops::check_resource(root, path)?;
    workspace::save(path, text, expected)
}

impl App {
    fn restore_buffer(&self, path: &Path) -> Option<Buffer> {
        let id = self.tabs.find_path(path)?;
        let doc = self.tabs.docs.iter().find(|d| d.id == id)?;
        Some(Buffer {
            id,
            revision: doc.revision,
            dirty: doc.dirty(),
            contents: doc.disk_text(),
        })
    }

    pub(in crate::app) fn local_restore_request(&mut self, entry: Entry) -> Result<(), String> {
        if self.files.busy || self.git_writing() {
            return Err("Workspace busy".into());
        }
        let archive = self.local_archive()?;
        let text = archive.read(&entry)?;
        let disk = current(&self.root, &entry.path)?;
        let buffer = self.restore_buffer(&entry.path);
        let action = if disk.is_none() {
            "Recreate missing file"
        } else {
            "Overwrite file on disk"
        };
        let mut body = format!(
            "{action}?\n\n{}\n{} · {}\n{} bytes",
            relative(&self.root, &entry.path),
            entry.source,
            local_date(entry.timestamp),
            text.len()
        );
        if buffer.as_ref().is_some_and(|b| b.dirty) {
            body.push_str(
                "\n\nUnsaved changes will be replaced. A recovery entry will be saved first.",
            );
        }
        if disk.is_some() {
            body.push_str("\nThe current file will be backed up in Local History.");
        }
        self.review(
            Review::LocalRestore(Box::new(Restore {
                root: self.root.clone(),
                entry,
                text,
                disk,
                buffer,
            })),
            "Restore Version",
            body,
        );
        Ok(())
    }

    pub(in crate::app) fn local_restore(&mut self, plan: Restore) -> Result<(), String> {
        if self.files.busy || self.git_writing() || self.root != plan.root {
            return Err("Workspace changed or busy".into());
        }
        let path = &plan.entry.path;
        let archive = self.local_archive()?;
        if archive.read(&plan.entry)? != plan.text
            || current(&self.root, path)? != plan.disk
            || self.restore_buffer(path) != plan.buffer
        {
            return Err("File or buffer changed · review restore again".into());
        }
        let policy = Policy::read(&self.root, self.user_settings.as_deref())?;
        let mut backups = Vec::new();
        if let Some(disk) = plan.disk.as_deref() {
            backups.push(("Before Restore", disk));
        }
        if let Some(buffer) = plan.buffer.as_ref().filter(|b| b.dirty) {
            backups.push(("Unsaved Changes Before Restore", buffer.contents.as_str()));
        }
        // Never silently discard changes or override the user's retention policy.
        if backups.len() > policy.limits.max_entries
            || backups
                .iter()
                .any(|(_, raw)| !policy.tracks(&self.root, path, raw.len()))
        {
            return Err("Local history limits prevent a recovery copy · save your current changes elsewhere first".into());
        }
        let limits = Limits {
            merge_ms: 0,
            ..policy.limits
        };
        for (source, raw) in &backups {
            archive.add(path, raw, source, now(), limits)?;
        }
        write(&self.root, path, &plan.text, plan.disk.as_deref())?;
        let mut notice = "Restored local history version".to_owned();
        if policy.tracks(&self.root, path, plan.text.len())
            && backups.len() < limits.max_entries
            && let Err(error) = archive.add(path, &plan.text, "File Restored", now(), limits)
        {
            notice = format!("Restored · could not record restored version · {error}");
        }
        if let Some(buffer) = plan.buffer {
            self.replace_disk_content(buffer.id, &plan.text);
            self.tabs.select(buffer.id);
            self.disk.saved(buffer.id);
            self.did_save(buffer.id);
            self.show(None);
        } else {
            self.open(path.clone(), None)?;
        }
        if path == &self.root.join(".vscode/settings.json") {
            self.reload_terminal_settings();
        }
        self.refresh();
        self.update_hits();
        self.refresh_timeline();
        self.status(notice);
        Ok(())
    }
}
