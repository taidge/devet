//! Edit one workspace setting without replacing unrelated JSONC or racing
//! open, dirty or externally replaced settings files.
use super::*;
use serde_json::{Map, Value};
use std::{fs, io::ErrorKind};

impl App {
    pub(super) fn persist_workspace_setting(
        &mut self,
        key: &str,
        value: Value,
        unchanged: impl FnOnce(&Map<String, Value>) -> bool,
    ) -> Result<(), String> {
        if self.files.busy || self.git_writing() {
            return Err("Wait for workspace file changes to finish".into());
        }
        let dir = self.root.join(".vscode");
        let path = dir.join("settings.json");
        let open = self.tabs.find_path(&path);
        let doc = self.tabs.docs.iter().find(|doc| Some(doc.id) == open);
        if doc.is_some_and(|d| d.dirty()) {
            return Err("Save pending edits to .vscode/settings.json first".into());
        }
        let root = dunce::canonicalize(&self.root).map_err(|e| e.to_string())?;
        match fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Ok(meta)
                if meta.is_dir()
                    && !meta.is_symlink()
                    && dunce::canonicalize(&dir)
                        .is_ok_and(|d| d.parent() == Some(root.as_path())) => {}
            _ => return Err("Cannot save settings outside the workspace directory".into()),
        }
        let source = match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_file() && !meta.is_symlink() => Some(workspace::read(&path)?),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            _ => return Err("Workspace settings must be a regular file".into()),
        };
        let raw = source.as_deref().unwrap_or("{}\n");
        let data = devet_config::jsonc(raw)?;
        let settings = data.as_object().ok_or("Expected a settings object")?;
        if !unchanged(settings) || doc.is_some_and(|doc| source.as_ref() != Some(&doc.original())) {
            self.reload_terminal_settings();
            self.reload_editor_settings();
            self.check_disk();
            return Err(
                "Workspace settings changed. Check the new value before toggling again".into(),
            );
        }
        let text = devet_config::settings::edit(raw, key, value)?;
        if !dir.exists() {
            fs::create_dir(&dir).map_err(|e| e.to_string())?;
        }
        workspace::save(&path, &text, source.as_deref())?;
        if let Some(id) = open {
            self.disk.saved(id);
            self.replace_disk_content(id, &text);
            self.sync_documents();
            self.update_hits();
            self.labels();
            self.render(false);
        }
        self.reload_terminal_settings();
        self.reload_editor_settings();
        Ok(())
    }
}
