//! Workspace search inputs are independent of editor Find and of the active
//! replacement preview. Only a completed search or explicit submit is saved.
use super::*;
use devet_storage::SearchHistory;

#[derive(Default)]
pub(super) struct History {
    pub(super) saved: SearchHistory,
    // A refresh, failed search, or a late result after Clear History must
    // never repopulate storage with an old input.
    pending: bool,
}

impl History {
    pub(super) fn user_input(&mut self, field: Focus) {
        if field != Focus::SearchReplace {
            self.pending = true;
        }
    }
    fn list(&mut self, field: Focus) -> Option<&mut Vec<String>> {
        Some(match field {
            Focus::Search => &mut self.saved.search,
            Focus::Include => &mut self.saved.include,
            Focus::Exclude => &mut self.saved.exclude,
            Focus::SearchReplace => &mut self.saved.replace,
            _ => return None,
        })
    }
}

impl App {
    fn field_value(&self, field: Focus) -> String {
        match field {
            Focus::Search => self.ui.query.get_untracked(),
            Focus::Include => self.ui.batch.include.get_untracked(),
            Focus::Exclude => self.ui.batch.exclude.get_untracked(),
            Focus::SearchReplace => self.ui.batch.replace.get_untracked(),
            _ => String::new(),
        }
    }
    pub(super) fn record_search_history(&mut self, replacement: bool) {
        self.search_history.pending = false;
        if self.ui.query.get_untracked().is_empty() {
            return;
        }
        let mut changed = false;
        for field in [
            Focus::Search,
            Focus::Include,
            Focus::Exclude,
            Focus::SearchReplace,
        ] {
            if field == Focus::SearchReplace && !replacement {
                continue;
            }
            let value = self.field_value(field);
            changed |= SearchHistory::record(self.search_history.list(field).unwrap(), &value);
        }
        if changed {
            self.remember();
        }
    }
    pub(super) fn accept_search_history(&mut self, version: u64) {
        if self.search_history.pending && self.search_version == version {
            self.record_search_history(false);
        }
    }
    pub(super) fn clear_search_history(&mut self) -> Result<(), String> {
        self.search_history = History::default();
        self.search_editors.clear_history();
        self.remember_checked()
            .map_err(|e| format!("Could not clear saved search history: {e}"))?;
        self.status("Search history cleared");
        Ok(())
    }

    pub(super) fn navigate_search_history(&mut self, previous: bool) {
        let field = self.focus;
        let value = self.field_value(field);
        let Some(list) = self.search_history.list(field) else {
            return;
        };
        // Entries are unique. The current value is a stable cursor even if
        // unrelated inputs have been edited since the previous keypress.
        let added = !list.contains(&value) && SearchHistory::record(list, &value);
        let at = list.iter().position(|s| s == &value).unwrap_or(list.len());
        let new_value = if previous {
            list.get(at.saturating_sub(1))
                .cloned()
                .unwrap_or_else(|| value.clone())
        } else {
            list.get(at + 1).cloned().unwrap_or_default()
        };
        if added {
            self.remember();
        }
        if new_value == value {
            return;
        }
        self.search_history.pending = false;
        if field == Focus::Search {
            set(self.ui.query, new_value);
            self.search_version += 1;
            self.search();
        } else {
            self.search_field(field, new_value);
        }
    }

    pub(super) fn find_in_folders(&mut self, paths: Vec<PathBuf>) -> Result<(), String> {
        let include = folder_filter(&self.root, &paths)?;
        self.panel = "searching";
        set(self.ui.batch.details, true);
        self.search_history.user_input(Focus::Include);
        self.search_field(Focus::Include, include);
        self.layout();
        self.focus(Focus::Search);
        self.render(false);
        Ok(())
    }
}

fn folder_filter(root: &Path, paths: &[PathBuf]) -> Result<String, String> {
    let mut folders = Vec::new();
    for path in paths {
        let resolved = dunce::canonicalize(path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !path.starts_with(root) || !resolved.starts_with(root) {
            return Err("Select resources in this workspace".into());
        }
        let folder = if resolved.is_dir() {
            resolved.as_path()
        } else if resolved.is_file() {
            resolved.parent().ok_or("Missing parent folder")?
        } else {
            return Err("Choose a file or folder to search".into());
        };
        let relative = folder
            .strip_prefix(root)
            .map_err(|_| "Folder outside workspace")?;
        if !folders.iter().any(|p| p == relative) {
            folders.push(relative.to_owned());
        }
    }
    if folders.iter().any(|p| p.as_os_str().is_empty()) {
        return Ok(String::new());
    }
    let mut patterns = Vec::new();
    for path in folders {
        let mut pattern = String::from("./");
        for (n, part) in path.iter().enumerate() {
            if n > 0 {
                pattern.push('/');
            }
            let name = part
                .to_str()
                .ok_or("Search requires Unicode folder names")?;
            if name.contains(['\\', '\r', '\n']) {
                return Err("Cannot express this folder in the search input".into());
            }
            for ch in name.chars() {
                if matches!(ch, '[' | ']' | '{' | '}' | '*' | '?' | ',') {
                    pattern.extend(['[', ch, ']']);
                } else {
                    pattern.push(ch);
                }
            }
        }
        // The filter treats ordinary literals as folders. Escaped classes
        // need an explicit directory suffix to include descendants.
        if pattern.contains('[') || pattern.ends_with(char::is_whitespace) {
            pattern.push('/');
        }
        patterns.push(pattern);
    }
    Ok(patterns.join(", "))
}

#[cfg(test)]
#[path = "search_history_tests.rs"]
mod tests;
