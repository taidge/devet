//! Native snippet menu. A row owns its body snapshot, never a command to
//! interpret. The document and selection must still match when it is chosen.
use super::*;
use serde_json::Value;
use std::{fs, io::Read};

struct Entry {
    name: String,
    prefix: String,
    detail: String,
    body: String,
}

#[derive(Default)]
pub(super) struct Picker {
    epoch: u64,
    at: (u64, u64, usize, usize),
    entries: Vec<Entry>,
    skipped: usize,
}

fn regular(path: &Path, dir: bool) -> bool {
    let Ok(meta) = path.symlink_metadata() else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    if dir { meta.is_dir() } else { meta.is_file() }
}

fn data(path: &Path) -> Option<Value> {
    if !regular(path, false) {
        return None;
    }
    let mut text = String::new();
    fs::File::open(path)
        .ok()?
        .take(1_048_577)
        .read_to_string(&mut text)
        .ok()?;
    if text.len() > 1_048_576 {
        return None;
    }
    devet_config::jsonc(text.trim_start_matches('\u{feff}')).ok()
}

fn parts(value: &Value, separator: &str) -> Option<String> {
    if let Some(s) = value.as_str() {
        return Some(s.into());
    }
    Some(
        value
            .as_array()?
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?
            .join(separator),
    )
}

impl Picker {
    fn load(&mut self, folder: &Path, lang: &str, user: bool) {
        if !regular(folder, true) {
            return;
        }
        let Ok(files) = fs::read_dir(folder) else {
            self.skipped += 1;
            return;
        };
        let mut paths = files
            .flatten()
            .take(4096)
            .map(|e| e.path())
            .filter(|p| {
                p.extension().is_some_and(|e| e == "code-snippets")
                    || (user
                        && p.extension().is_some_and(|e| e == "json")
                        && p.file_stem().is_some_and(|s| s == lang))
            })
            .collect::<Vec<_>>();
        paths.sort();
        let origin = if user { "User" } else { "Workspace" };
        for path in paths.into_iter().take(64) {
            let Some(Value::Object(map)) = data(&path) else {
                self.skipped += 1;
                continue;
            };
            for (name, v) in map {
                if self.entries.len() >= 1024 {
                    self.skipped += 1;
                    return;
                }
                if let Some(scope) = v["scope"].as_str()
                    && !scope.trim().is_empty()
                    && !scope
                        .split(',')
                        .any(|s| s.trim().eq_ignore_ascii_case(lang))
                {
                    continue;
                }
                let Some(body) = parts(&v["body"], "\n") else {
                    self.skipped += 1;
                    continue;
                };
                let prefix = parts(&v["prefix"], ", ").unwrap_or_default();
                let description = v["description"].as_str().unwrap_or_default();
                self.entries.push(Entry {
                    name,
                    prefix,
                    body,
                    detail: format!("{origin}  {description}"),
                });
            }
        }
    }

    fn defaults(&mut self, lang: &str) {
        let mut add = |name: &str, prefix: &str, body: &str| {
            self.entries.push(Entry {
                name: name.into(),
                prefix: prefix.into(),
                detail: "Built-in".into(),
                body: body.into(),
            })
        };
        if lang == "rust" {
            add(
                "Function",
                "fn",
                "fn ${1:name}(${2:input}: ${3:i32}) -> $3 {\n    $0\n}",
            );
            add(
                "Unit test",
                "test",
                "#[test]\nfn ${1:test_name}() {\n    $0\n}",
            );
            add(
                "Match expression",
                "match",
                "match ${1:value} {\n    ${2:pattern} => ${3:result},\n    _ => $0,\n}",
            );
            add(
                "Struct",
                "struct",
                "${1|pub ,pub(crate) ,|}struct ${2:Name} {\n    $0\n}",
            );
            add(
                "For loop",
                "for",
                "for ${1:item} in ${2:items} {\n    $0\n}",
            );
            add("Implementation", "impl", "impl ${1:Name} {\n    $0\n}");
        }
        add(
            "Task annotation",
            "todo",
            "${1|TODO,FIXME,NOTE|}: ${2:description}$0",
        );
        add(
            "Markdown link",
            "link",
            "[${1:$TM_SELECTED_TEXT}](${2:https://})$0",
        );
    }
}

impl App {
    pub(super) fn snippet_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != "snippets" {
            return false;
        }
        let q = self.ui.filter.get_untracked().to_lowercase();
        let mut rows = self
            .snippets
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| {
                e.name.to_lowercase().contains(&q) || e.prefix.to_lowercase().contains(&q)
            })
            .take(64)
            .map(|(i, e)| Item {
                label: e.name.clone(),
                detail: format!("{}  ·  {}", e.prefix, e.detail),
                icon: "symbol".into(),
                active: false,
                depth: 0,
                action: Action::Cmd(format!("snippetApply:{}:{i}", self.snippets.epoch)),
            })
            .collect::<Vec<_>>();
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        true
    }

    pub(super) fn snippet_command(&mut self, cmd: &str) -> Result<(), String> {
        if self.diff_open() {
            return Err("Close the read-only diff to use snippets".into());
        }
        let (doc, ed) = self.active().ok_or("Open a document first")?;
        let at = (doc.id, doc.revision, ed.anchor, ed.head);
        if cmd == "insertSnippet" {
            let lang = services::language_id(&doc.language);
            let mut picker = Picker {
                epoch: self.snippets.epoch.wrapping_add(1),
                at,
                ..Default::default()
            };
            picker.load(&self.root.join(".vscode"), &lang, false);
            if let Some(folder) = self.key_file.as_deref().and_then(Path::parent) {
                picker.load(&folder.join("snippets"), &lang, true);
            }
            picker.defaults(&lang);
            self.snippets = picker;
            self.choice = 0;
            set(self.ui.palette, "snippets".into());
            set(self.ui.filter, String::new());
            self.snippet_choices();
            self.focus(Focus::Palette);
            if self.snippets.skipped > 0 {
                self.status(format!(
                    "Skipped {} invalid or oversized snippet sources",
                    self.snippets.skipped
                ));
            }
            return Ok(());
        }
        if let Some(key) = cmd.strip_prefix("snippetApply:") {
            let stale = "Snippet expired · Open Insert Snippet again";
            let (epoch, index) = key.split_once(':').ok_or(stale)?;
            if epoch.parse::<u64>().ok() != Some(self.snippets.epoch) || self.snippets.at != at {
                return Err(stale.into());
            }
            let entries = std::mem::take(&mut self.snippets.entries);
            let body = &entries
                .get(index.parse::<usize>().map_err(|_| stale)?)
                .ok_or(stale)?
                .body;
            let (doc, ed) = self.active().ok_or(stale)?;
            ed.insert_snippet(doc, body)?;
            self.focus(Focus::Code);
            self.edited();
            return Ok(());
        }
        if !ed.snippet_active(doc) {
            return Err("No active snippet".into());
        }
        match cmd {
            "snippetNext" | "snippetPrev" => {
                ed.snippet_step(doc, cmd == "snippetPrev");
            }
            "snippetChoice" | "snippetChoicePrev" => {
                if !ed.snippet_cycle(doc, cmd == "snippetChoicePrev") {
                    return Err("This placeholder has no choices".into());
                }
                self.edited();
                return Ok(());
            }
            "snippetCancel" => {
                ed.snippet_cancel();
                ed.set_head(ed.head, false);
            }
            _ => return Err("Unknown snippet command".into()),
        }
        self.render(true);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn scoped_templates_share_session_with_editor_and_undo() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join(".vscode");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("shared.code-snippets"),r#"{
            // Scoped, multi-line snippet with two prefixes
            "Other":{"scope":"python","prefix":"duet","body":"other"},
            "Pair":{"scope":"c, rust","prefix":["pair","duet"],"body":["${1:word} $1","${2|A,B|}$0"],},
        }"#).unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, tmp.path());
        app.tabs.open("snippet.rs".into(), "  ".into());
        app.show(None);
        app.active().unwrap().1.set_head(2, false);
        let run = |app: &mut App, name: &str| app.act(Action::Cmd(name.into())).unwrap();
        run(&mut app, "insertSnippet");
        app.act(Action::Filter("duet".into())).unwrap();
        assert_eq!(app.ui.choices.get_untracked().len(), 1);
        run(&mut app, "choose");
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.selected(doc), "word");
        ed.insert(doc, "值");
        app.edited();
        run(&mut app, "snippetNext");
        run(&mut app, "snippetChoice");
        assert_eq!(app.tabs.current().unwrap().text, "  值 值\n  B");
        run(&mut app, "snippetPrev");
        let (doc, ed) = app.active().unwrap();
        assert_eq!(ed.selected(doc), "值");
        run(&mut app, "snippetCancel");
        run(&mut app, "undo");
        assert_eq!(app.tabs.current().unwrap().text, "  值 值\n  A");
    }

    #[test]
    fn stale_picker_rejects_moved_cursor_and_new_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, tmp.path());
        app.tabs.open("src.rs".into(), "abc".into());
        app.show(None);
        app.cmd("insertSnippet").unwrap();
        let action = app.ui.choices.get_untracked()[0].action.clone();
        app.active().unwrap().1.set_head(2, false);
        assert!(app.act(action.clone()).is_err());
        app.active().unwrap().1.set_head(0, false);
        app.cmd("insertSnippet").unwrap();
        assert!(app.act(action).is_err());
        assert_eq!(app.tabs.current().unwrap().text, "abc");
    }
}
