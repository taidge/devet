use super::*;
use crate::kernel::RangeTracker;
use std::{ops::Range, sync::Arc};
use workspace::Pattern;

#[derive(Default)]
pub(super) struct ScopeState {
    tracker: Option<RangeTracker>,
    first: bool,
    no_loop: bool,
}

fn selection(ed: &Editor) -> Range<usize> {
    ed.head.min(ed.anchor)..ed.head.max(ed.anchor)
}

fn selected_ranges(doc: &Document, ed: &Editor) -> Vec<Range<usize>> {
    let mut ranges = std::iter::once(selection(ed))
        .chain(ed.secondary().iter().map(|cursor| cursor.range()))
        .filter(|range| !range.is_empty() && doc.text.get(range.clone()).is_some())
        .collect::<Vec<_>>();
    ranges.sort_unstable_by_key(|r| r.start);
    let mut scopes: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for mut range in ranges {
        // A multi-line selection searches whole lines. The next line's
        // first column is not part of a selection ending just after LF.
        if doc.text[range.clone()].contains('\n') {
            range.start = doc.text[..range.start].rfind('\n').map_or(0, |i| i + 1);
            if doc.text.as_bytes()[range.end - 1] == b'\n' {
                range.end -= 1;
            } else {
                range.end += doc.text[range.end..]
                    .find('\n')
                    .unwrap_or(doc.text.len() - range.end);
            }
        }
        if let Some(last) = scopes.last_mut()
            && range.start < last.end
        {
            last.end = last.end.max(range.end);
        } else {
            scopes.push(range);
        }
    }
    scopes
}

pub(super) fn seed(doc: &Document, ed: &Editor, option: &str) -> Option<String> {
    if option == "never" {
        return None;
    }
    let mut range = selection(ed);
    if range.is_empty() && option != "selection" {
        let word = |c: &char| c.is_alphanumeric() || *c == '_';
        range.start -= doc
            .text
            .get(..range.start)?
            .chars()
            .rev()
            .take_while(word)
            .map(char::len_utf8)
            .sum::<usize>();
        range.end += doc
            .text
            .get(range.end..)?
            .chars()
            .take_while(word)
            .map(char::len_utf8)
            .sum::<usize>();
    }
    let selected = doc.text.get(range)?;
    (!selected.is_empty() && !selected.contains('\n')).then(|| selected.to_owned())
}

impl App {
    pub(super) fn find_ranges(&self) -> Option<Arc<[Range<usize>]>> {
        let doc = self.tabs.current()?;
        self.find_scope
            .borrow()
            .tracker
            .as_ref()?
            .get(self.editors.get(&doc.id)?, doc)
    }

    pub(super) fn clear_find_scope(&self) {
        *self.find_scope.borrow_mut() = ScopeState::default();
        set(self.ui.find_in_selection, false);
    }

    pub(super) fn sync_find_document(&self) {
        if self.find_scope.borrow().tracker.is_some() && self.find_ranges().is_none() {
            self.hide_find();
        } else {
            self.count_matches();
        }
    }

    pub(super) fn track_find_scope(&mut self) {
        if !self.ui.find_mode.get_untracked().is_empty() {
            self.count_matches();
        }
    }

    fn capture_find_scope(&mut self) -> bool {
        let Some((doc, ed)) = self.active() else {
            return false;
        };
        let ranges = selected_ranges(doc, ed);
        let Some(tracker) = RangeTracker::new(ed, doc, ranges) else {
            return false;
        };
        let state = self.find_scope.get_mut();
        state.tracker = Some(tracker);
        state.first = true;
        set(self.ui.find_in_selection, true);
        true
    }

    pub(super) fn toggle_find_scope(&mut self) {
        if self.diff_open() || self.terminal_editor_id().is_some() {
            return;
        }
        if !matches!(
            self.ui.find_mode.get_untracked().as_str(),
            "find" | "replace"
        ) {
            self.open_find("find");
            if self.ui.find_in_selection.get_untracked() {
                return;
            }
        }
        if self.find_scope.get_mut().tracker.take().is_some() {
            self.find_scope.get_mut().first = false;
            set(self.ui.find_in_selection, false);
        } else if !self.capture_find_scope() {
            self.status("Select text to find within the selection");
            return;
        }
        self.count_matches();
        self.render(false);
    }

    pub(super) fn open_find(&mut self, cmd: &str) {
        if self.diff_open() || self.terminal_editor_id().is_some() {
            return;
        }
        let ui = self.ui;
        if cmd == "goto" {
            self.clear_find_scope();
            set(ui.needle, String::new());
        } else {
            if ui.find_mode.get_untracked() == "goto" {
                set(ui.needle, String::new());
            }
            let config = devet_config::settings::load(&self.root).unwrap_or_default();
            self.find_scope.get_mut().no_loop =
                config.get("editor.find.loop").and_then(|v| v.as_bool()) == Some(false);
            if self.find_ranges().is_none() {
                self.find_scope.get_mut().tracker = None;
                set(ui.find_in_selection, false);
                let Some((doc, ed)) = self.active() else {
                    return;
                };
                let option = |name: &str| config.get(name).and_then(|v| v.as_str()).unwrap_or("");
                let auto = match option("editor.find.autoFindInSelection") {
                    "always" => true,
                    "multiline" => doc
                        .text
                        .get(selection(ed))
                        .is_some_and(|s| s.contains('\n')),
                    _ => false,
                };
                if let Some(text) =
                    seed(doc, ed, option("editor.find.seedSearchStringFromSelection"))
                {
                    let text = if ui.find_options.get_untracked().regex {
                        regex::escape(&text)
                    } else {
                        text
                    };
                    set(ui.needle, text);
                }
                if auto {
                    self.capture_find_scope();
                }
            }
        }
        set(ui.find_mode, cmd.to_owned());
        self.count_matches();
        self.focus(Focus::Find);
        self.render(false);
    }

    pub(super) fn toggle_match_option(&mut self, cmd: &str) {
        let global = cmd.starts_with("search");
        let field = if global {
            self.ui.search_options
        } else {
            self.ui.find_options
        };
        let mut options = field.get_untracked();
        if cmd.ends_with("Case") {
            options.case = !options.case;
        }
        if cmd.ends_with("Word") {
            options.word = !options.word;
        }
        if cmd.ends_with("Regex") {
            options.regex = !options.regex;
        }
        set(field, options);
        if global {
            self.search_version += 1;
            self.search();
            self.focus(Focus::Search);
        } else {
            self.count_matches();
            self.focus(Focus::Find);
        }
    }

    pub(super) fn count_matches(&self) {
        let ui = self.ui;
        let query = ui.needle.get_untracked();
        let count = if ui.find_mode.get_untracked() == "goto" || query.is_empty() {
            String::new()
        } else if let Some(doc) = self.tabs.current() {
            match Pattern::new(&query, ui.find_options.get_untracked()) {
                Ok(pattern) => {
                    let count = if self.find_scope.borrow().tracker.is_some() {
                        let Some(ranges) = self.find_ranges() else {
                            set(ui.match_count, "Stale".into());
                            return;
                        };
                        pattern.matches_in(&doc.text, &ranges).take(1000).count()
                    } else {
                        pattern.count(&doc.text, 1000)
                    };
                    if count == 1000 {
                        "999+".into()
                    } else {
                        count.to_string()
                    }
                }
                Err(_) => "Invalid".into(),
            }
        } else {
            String::new()
        };
        set(ui.match_count, count);
    }

    pub(super) fn find(&mut self, cmd: &str) {
        if self.diff_open() {
            return;
        }
        // A delayed button action must never become an unscoped replacement
        // after Escape, a document switch, or a change to the Go to Line UI.
        if matches!(cmd, "replaceOne" | "replaceAll")
            && !matches!(
                self.ui.find_mode.get_untracked().as_str(),
                "find" | "replace"
            )
        {
            return;
        }
        let query = self.ui.needle.get_untracked();
        if query.is_empty() {
            self.focus(Focus::Find);
            return;
        }
        if self.ui.find_mode.get_untracked() == "goto" {
            let mut parts = query.trim().split(':');
            if let Some(line) = parts.next().and_then(|s| s.parse::<usize>().ok()) {
                let col = parts.next().and_then(|v| v.parse().ok()).unwrap_or(1);
                if let Some((doc, ed)) = self.active() {
                    ed.jump(doc, line.max(1), col.max(1), false);
                }
                self.hide_find();
                self.focus(Focus::Code);
                self.render(true);
            } else {
                self.status("Enter a line number or line:column");
            }
            return;
        }
        let pattern = match Pattern::new(&query, self.ui.find_options.get_untracked()) {
            Ok(p) => p,
            Err(e) => {
                self.status(e.lines().last().unwrap_or("Invalid search pattern"));
                return;
            }
        };
        let replacement = self
            .ui
            .replacement
            .get_untracked()
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        let state = self.find_scope.get_mut();
        let tracker = state.tracker.clone();
        let wrap = !state.no_loop;
        let first = std::mem::take(&mut state.first);
        let Some((doc, ed)) = self.active() else {
            return;
        };
        let mut scopes = tracker.as_ref().and_then(|tracker| tracker.get(ed, doc));
        if tracker.is_some() && scopes.is_none() {
            self.status("Selection changed. Select the search range again.");
            return;
        }
        if cmd == "replaceAll" {
            let all = [0..doc.text.len()];
            match pattern.replace_all_in(
                &doc.text,
                scopes.as_deref().unwrap_or(&all),
                &replacement,
                workspace::MAX_BYTES as usize,
            ) {
                Err(e) => self.status(e),
                Ok((text, n, ranges)) => {
                    if n > 0 && text != doc.text {
                        let len = doc.text.len();
                        let at = ranges[0].start;
                        ed.cancel_linked();
                        ed.snippet_cancel();
                        ed.replace_and_select(doc, 0..len, text, at..at);
                        if let Some(tracker) = tracker {
                            tracker.update(ed, doc, ranges);
                            self.find_scope.get_mut().first = true;
                        }
                        self.edited();
                    }
                    self.status(format!("Replaced {n} matches"));
                }
            }
            return;
        }
        let mut current = selection(ed);
        let mut changed = false;
        if cmd == "replaceOne" {
            let all = [0..doc.text.len()];
            match pattern.replace_one_in(
                &doc.text,
                scopes.as_deref().unwrap_or(&all),
                current.clone(),
                &replacement,
            ) {
                Err(error) => {
                    self.status(error);
                    return;
                }
                Ok(Some(insert)) => {
                    let end = current.start + insert.len();
                    ed.cancel_linked();
                    ed.snippet_cancel();
                    ed.replace_and_select(doc, current, insert, end..end);
                    current = end..end;
                    scopes = tracker.as_ref().and_then(|tracker| tracker.get(ed, doc));
                    changed = true;
                }
                Ok(None) => {}
            }
        }
        let backwards = cmd == "previousMatch";
        let hit = if tracker.is_some() || !wrap {
            let all = [0..doc.text.len()];
            let ranges = if tracker.is_some() {
                scopes.as_deref().unwrap_or_default()
            } else {
                &all
            };
            pattern.find_in(
                &doc.text,
                ranges,
                (!first || changed).then_some(current),
                backwards,
                wrap,
            )
        } else {
            pattern.find(&doc.text, current, backwards)
        };
        if let Some(range) = &hit {
            ed.set_head(range.start, false);
            ed.set_head(range.end, true);
        }
        if changed {
            self.edited();
        } else {
            self.count_matches();
        }
        self.status(if changed {
            "Replaced one match"
        } else if hit.is_some() {
            "Match selected"
        } else {
            "No matches"
        });
        if !self.ui.find_mode.get_untracked().is_empty() {
            self.focus(Focus::Find);
        }
        self.render(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(win: &WindowApp, root: &Path, text: &str) -> App {
        let mut app = create(win, root);
        app.tabs.open(root.join("scope.txt"), text.into());
        app.show(None);
        app
    }

    fn select(app: &mut App, range: Range<usize>, all: bool) {
        let (doc, ed) = app.active().unwrap();
        ed.set_head(range.end, false);
        ed.set_head(range.start, true);
        if all {
            ed.select_occurrences(doc, true).unwrap();
        }
    }

    fn current(app: &mut App) -> Range<usize> {
        selection(app.active().unwrap().1)
    }

    #[test]
    fn scoped_replacements_navigate_only_captured_ranges_and_undo_once() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let original = "猫1 x1 猫1 x1";
        let mut app = fixture(&win, dir.path(), original);
        select(&mut app, 0..4, true);
        app.cmd("replace").unwrap();
        app.cmd("findRegex").unwrap();
        app.act(Action::Needle("([0-9])".into())).unwrap();
        assert_eq!(app.ui.match_count.get_untracked(), "4");
        app.cmd("toggleFindInSelection").unwrap();
        assert_eq!(app.ui.match_count.get_untracked(), "2");
        assert_eq!(&*app.find_ranges().unwrap(), &[0..4, 8..12]);
        app.cmd("previousMatch").unwrap();
        assert_eq!(current(&mut app), 11..12);
        app.cmd("match").unwrap();
        assert_eq!(current(&mut app), 3..4);
        app.act(Action::Replacement("界$1".into())).unwrap();
        app.cmd("replaceOne").unwrap();
        assert_eq!(&*app.find_ranges().unwrap(), &[0..7, 11..15]);
        assert_eq!(current(&mut app), 14..15);
        assert_eq!(app.tabs.current().unwrap().text, "猫界1 x1 猫1 x1");
        app.cmd("undo").unwrap();
        assert_eq!(&*app.find_ranges().unwrap(), &[0..4, 8..12]);
        app.cmd("replaceAll").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "猫界1 x1 猫界1 x1");
        assert_eq!(&*app.find_ranges().unwrap(), &[0..7, 11..18]);
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, original);
        assert_eq!(&*app.find_ranges().unwrap(), &[0..4, 8..12]);
        app.cmd("redo").unwrap();
        assert_eq!(&*app.find_ranges().unwrap(), &[0..7, 11..18]);
        app.cmd("toggleFindInSelection").unwrap();
        assert!(app.find_ranges().is_none());
        assert_eq!(app.ui.match_count.get_untracked(), "4");
    }

    #[test]
    fn multiline_auto_scope_excludes_next_line_and_obeys_no_loop() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        std::fs::create_dir(dir.path().join(".vscode")).unwrap();
        std::fs::write(
            dir.path().join(".vscode/settings.json"),
            r#"{
            "editor.find.autoFindInSelection": "multiline",
            "editor.find.seedSearchStringFromSelection": "never",
            "editor.find.loop": false
        }"#,
        )
        .unwrap();
        let mut app = fixture(&win, dir.path(), "a1\nb2\nc3");
        select(&mut app, 0..2, false);
        app.cmd("find").unwrap();
        assert!(app.ui.needle.get_untracked().is_empty());
        assert!(!app.ui.find_in_selection.get_untracked());
        select(&mut app, 1..6, false);
        app.cmd("replace").unwrap();
        assert_eq!(&*app.find_ranges().unwrap(), &[0..5]);
        app.cmd("findRegex").unwrap();
        app.act(Action::Needle("^".into())).unwrap();
        assert_eq!(app.ui.match_count.get_untracked(), "2");
        for expected in [0..0, 3..3, 3..3] {
            app.cmd("match").unwrap();
            assert_eq!(current(&mut app), expected);
        }
        app.act(Action::Replacement("🦀".into())).unwrap();
        app.cmd("replaceAll").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "🦀a1\n🦀b2\nc3");
        assert_eq!(&*app.find_ranges().unwrap(), &[0..13]);
        app.cmd("goto").unwrap();
        assert!(!app.ui.find_in_selection.get_untracked());
    }

    #[test]
    fn multicursor_typing_preserves_the_unselected_gap_and_tracks_undo() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        std::fs::create_dir(dir.path().join(".vscode")).unwrap();
        std::fs::write(
            dir.path().join(".vscode/settings.json"),
            r#"{
            "editor.find.autoFindInSelection": "always"
        }"#,
        )
        .unwrap();
        let mut app = fixture(&win, dir.path(), "foo x foo");
        select(&mut app, 0..3, true);
        app.cmd("replace").unwrap();
        assert_eq!(app.ui.needle.get_untracked(), "foo");
        assert_eq!(&*app.find_ranges().unwrap(), &[0..3, 6..9]);
        let (doc, ed) = app.active().unwrap();
        ed.insert(doc, "界🐾");
        app.edited();
        assert_eq!(app.ui.match_count.get_untracked(), "0");
        assert_eq!(&*app.find_ranges().unwrap(), &[0..7, 10..17]);
        app.act(Action::Needle("x".into())).unwrap();
        app.act(Action::Replacement("bad".into())).unwrap();
        app.cmd("replaceAll").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "界🐾 x 界🐾");
        app.cmd("undo").unwrap();
        assert_eq!(&*app.find_ranges().unwrap(), &[0..3, 6..9]);
        assert_eq!(app.active().unwrap().1.selection_count(), 2);
        app.cmd("redo").unwrap();
        assert_eq!(&*app.find_ranges().unwrap(), &[0..7, 10..17]);
    }

    #[test]
    fn stale_reload_and_document_switch_cannot_widen_a_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = fixture(&win, dir.path(), "foo foo");
        select(&mut app, 0..3, false);
        app.cmd("replace").unwrap();
        app.cmd("toggleFindInSelection").unwrap();
        app.act(Action::Replacement("bad".into())).unwrap();
        let id = app.tabs.active.unwrap();
        app.tabs.revert(id, "foo updated");
        app.count_matches();
        assert_eq!(app.ui.match_count.get_untracked(), "Stale");
        app.cmd("replaceAll").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "foo updated");
        app.tabs
            .open(dir.path().join("next.txt"), "foo again".into());
        app.show(None);
        assert!(!app.ui.find_in_selection.get_untracked());
        assert!(app.ui.find_mode.get_untracked().is_empty());
        app.cmd("replaceAll").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "foo again");
    }

    #[test]
    fn regex_case_word_and_captures_have_one_undo_step() {
        let root = tempfile::tempdir().unwrap();
        let window = WindowApp::new();
        let mut app = create(&window, root.path());
        let original = "x1 X2 x3x";
        app.tabs.open(root.path().join("demo.txt"), original.into());
        app.show(None);
        app.cmd("replace").unwrap();
        app.act(Action::Needle("x([0-9])".into())).unwrap();
        for cmd in ["findRegex", "findWord", "findCase"] {
            app.cmd(cmd).unwrap();
        }
        assert_eq!(app.ui.match_count.get_untracked(), "2");
        app.act(Action::Replacement("num$1".into())).unwrap();
        app.cmd("replaceAll").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "num1 num2 x3x");
        app.cmd("undo").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, original);
        app.cmd("match").unwrap();
        app.cmd("replaceOne").unwrap();
        assert_eq!(app.tabs.current().unwrap().text, "num1 X2 x3x");
    }
}
