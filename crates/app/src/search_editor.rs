//! Search editors keep their editable body in the normal document model.
//! A window owns one cancellable search worker. Each tab has its own request,
//! match index and progress, independent of the sidebar and in-buffer Find.
use super::*;
use devet_files::search_editor::{self as engine, Results};
use devet_search_document::Config;
use devet_storage::SearchHistory;
use std::{
    ops::Range,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

type Ranges = Arc<[Range<usize>]>;
type Token = Arc<AtomicBool>;

enum Answer {
    Due,
    Run(Results),
    Index(Vec<Range<usize>>),
}
pub(super) struct Complete {
    id: u64,
    token: Token,
    result: Result<Answer, String>,
}
enum Input {
    Delay,
    Files(PathBuf, HashMap<PathBuf, String>, Vec<String>),
    Body(String),
}
struct Request {
    id: u64,
    due: Instant,
    token: Token,
    config: Config,
    input: Input,
}
struct Worker {
    queue: Arc<Mutex<HashMap<u64, Request>>>,
    signal: mpsc::Sender<()>,
}
impl Worker {
    fn start(bus: Bus) -> Self {
        let (signal, events) = mpsc::channel();
        let queue = Arc::new(Mutex::new(HashMap::<u64, Request>::new()));
        let jobs = queue.clone();
        thread::spawn(move || {
            loop {
                let job = {
                    let mut jobs = jobs.lock().unwrap();
                    jobs.retain(|_, r| !r.token.load(Ordering::Relaxed));
                    let earliest = jobs.values().min_by_key(|r| r.due).map(|r| (r.id, r.due));
                    match earliest {
                        None => {
                            drop(jobs);
                            if events.recv().is_err() {
                                break;
                            }
                            continue;
                        }
                        Some((id, due)) if due <= Instant::now() => jobs.remove(&id).unwrap(),
                        Some((_, due)) => {
                            drop(jobs);
                            if matches!(
                                events.recv_timeout(due.saturating_duration_since(Instant::now())),
                                Err(mpsc::RecvTimeoutError::Disconnected)
                            ) {
                                break;
                            }
                            continue;
                        }
                    }
                };
                let result = match job.input {
                    Input::Delay => Ok(Answer::Due),
                    Input::Files(root, open, excludes) => engine::search_with_excludes(
                        &root,
                        &job.config,
                        &open,
                        &job.token,
                        &excludes,
                    )
                    .map(Answer::Run),
                    Input::Body(body) => engine::highlights(&job.config, &body).map(Answer::Index),
                };
                if !job.token.load(Ordering::Relaxed) {
                    bus.post(Message::SearchEditor(Complete {
                        id: job.id,
                        token: job.token,
                        result,
                    }));
                }
            }
        });
        Self { queue, signal }
    }
    fn submit(&self, r: Request) {
        self.queue.lock().unwrap().insert(r.id, r);
        let _ = self.signal.send(());
    }
}
struct Pending {
    token: Token,
    remember: bool,
    run: bool,
}
impl Drop for Pending {
    fn drop(&mut self) {
        self.token.store(true, Ordering::Relaxed);
    }
}
#[derive(Default)]
struct Page {
    revision: u64,
    matches: Ranges,
    summary: String,
    pending: Option<Pending>,
    context: usize,
}
#[derive(Default)]
pub(super) struct State {
    pub(super) previous: Option<Config>,
    pages: HashMap<u64, Page>,
    shown: Option<u64>,
    worker: Option<Worker>,
    settings: serde_json::Map<String, serde_json::Value>,
}
impl State {
    pub(super) fn apply_settings(&mut self, mut map: serde_json::Map<String, serde_json::Value>) {
        map.retain(|k, _| {
            matches!(
                k.as_str(),
                "files.exclude"
                    | "search.exclude"
                    | "editor.find.seedSearchStringFromSelection"
                    | "search.searchOnType"
                    | "search.searchOnTypeDebouncePeriod"
            ) || k.starts_with("search.searchEditor.")
        });
        self.settings = map;
    }
    pub(super) fn clear_history(&mut self) {
        self.previous = None;
        for page in self.pages.values_mut() {
            if let Some(p) = &mut page.pending {
                p.remember = false;
            }
        }
    }
    fn excludes(&self) -> Vec<String> {
        let mut rules = std::collections::BTreeMap::new();
        for name in ["files.exclude", "search.exclude"] {
            if let Some(map) = self.settings.get(name).and_then(|v| v.as_object()) {
                for (glob, value) in map {
                    if let Some(enabled) = value.as_bool() {
                        rules.insert(glob, enabled);
                    }
                }
            }
        }
        rules
            .into_iter()
            .filter(|(_, on)| *on)
            .map(|(glob, _)| glob.clone())
            .collect()
    }
    fn on_type(&self) -> bool {
        self.settings
            .get("search.searchOnType")
            .and_then(|v| v.as_bool())
            .unwrap_or(true)
    }
    fn context(&self) -> Option<usize> {
        match self
            .settings
            .get("search.searchEditor.defaultNumberOfContextLines")
        {
            Some(v) if v.is_null() => None,
            v => Some(v.and_then(|v| v.as_u64()).unwrap_or(1).min(1000) as usize),
        }
    }
    fn schedule(&mut self, bus: &Bus, doc: &Document, input: Input, delay: u64) {
        let Some(config) = doc.search_config() else {
            return;
        };
        let page = self.pages.entry(doc.id).or_default();
        let run = !matches!(input, Input::Body(_));
        if page.revision != doc.revision {
            page.matches = Arc::default();
        }
        page.revision = doc.revision;
        page.summary = if run {
            "Searching…"
        } else {
            "Updating matches…"
        }
        .into();
        let token = Token::default();
        page.pending = Some(Pending {
            token: token.clone(),
            remember: run,
            run,
        });
        self.worker
            .get_or_insert_with(|| Worker::start(bus.clone()))
            .submit(Request {
                id: doc.id,
                due: Instant::now() + Duration::from_millis(delay),
                token,
                config: config.clone(),
                input,
            });
    }
}

pub(super) fn handles(command: &str) -> bool {
    matches!(
        command,
        "search.action.openNewEditor"
            | "search.action.openEditor"
            | "search.action.openNewEditorFromView"
            | "search.action.openInEditor"
            | "rerunSearchEditorSearch"
            | "selectAllSearchEditorMatches"
            | "search.searchEditor.action.deleteFileResults"
            | "cleanSearchEditorState"
    ) || command.starts_with("searchEditor.")
}

impl App {
    pub(super) fn is_search_editor(&self) -> bool {
        self.terminal_editor_id().is_none()
            && !self.diff_open()
            && self
                .tabs
                .current()
                .is_some_and(|d| d.search_config().is_some())
    }
    pub(super) fn search_decorations(&self, id: Option<u64>) -> Ranges {
        id.and_then(|id| self.search_editors.pages.get(&id))
            .map(|p| p.matches.clone())
            .unwrap_or_default()
    }
    pub(super) fn sync_search_editor(&mut self) {
        let state = &mut self.search_editors;
        if !state.pages.is_empty() {
            state.pages.retain(|id, _| {
                self.tabs
                    .docs
                    .iter()
                    .any(|d| d.id == *id && d.search_config().is_some())
            });
        }
        for id in [self.tabs.active, self.panes.other].into_iter().flatten() {
            let Some(d) = self
                .tabs
                .docs
                .iter()
                .find(|d| d.id == id && d.search_config().is_some())
            else {
                continue;
            };
            if state
                .pages
                .get(&id)
                .is_none_or(|p| p.revision != d.revision)
            {
                if d.text.is_empty() {
                    state.pages.insert(
                        id,
                        Page {
                            revision: d.revision,
                            ..Default::default()
                        },
                    );
                } else {
                    state.schedule(&self.bus, d, Input::Body(d.text.clone()), 50);
                }
            }
        }
        let ui = self.ui.search_editor;
        if self.is_search_editor() {
            let d = self.tabs.current().unwrap();
            if self.search_editors.shown.replace(d.id) != Some(d.id) {
                ui.reset();
            }
            let page = &self.search_editors.pages[&d.id];
            ui.show(
                d.search_config(),
                &page.summary,
                page.pending.as_ref().is_some_and(|p| p.run),
            );
        } else {
            self.search_editors.shown = None;
            ui.show(None, "", false);
        }
    }

    pub(super) fn search_editor_ready(&mut self, done: Complete) {
        let id = done.id;
        let Some(page) = self.search_editors.pages.get_mut(&id) else {
            return;
        };
        if !page
            .pending
            .as_ref()
            .is_some_and(|p| Arc::ptr_eq(&p.token, &done.token))
        {
            return;
        }
        let Some(doc) = self
            .tabs
            .docs
            .iter()
            .find(|d| d.id == id && d.revision == page.revision)
        else {
            page.pending = None;
            return;
        };
        let request = page.pending.take().unwrap();
        let mut remember = false;
        match done.result {
            // Take the snapshot when the quiet period ends. Superseded inputs
            // never copy open documents and edits made during the delay are seen.
            Ok(Answer::Due) => {
                page.pending = Some(request);
                let job = Request {
                    id,
                    token: done.token,
                    due: Instant::now(),
                    config: doc.search_config().unwrap().clone(),
                    input: self.search_snapshot(),
                };
                self.search_editors.worker.as_ref().unwrap().submit(job);
                return;
            }

            Ok(Answer::Run(results)) => {
                let config = doc.search_config().unwrap().clone();
                if let Err(e) = self.tabs.search_results(id, &results.text) {
                    page.summary = e;
                } else {
                    let d = self.tabs.docs.iter().find(|d| d.id == id).unwrap();
                    page.revision = d.revision;
                    page.matches = results.matches.into();
                    page.summary = results
                        .text
                        .lines()
                        .next()
                        .unwrap_or("No results")
                        .to_owned();
                    if results.limited {
                        page.summary.push_str(" · Limited");
                    }
                    if request.remember {
                        let h = &mut self.search_history.saved;
                        for (list, value) in [
                            (&mut h.search, &config.query),
                            (&mut h.include, &config.include),
                            (&mut h.exclude, &config.exclude),
                        ] {
                            remember |= SearchHistory::record(list, value);
                        }
                        remember |= self.search_editors.previous.as_ref() != Some(&config);
                        self.search_editors.previous = Some(config);
                    }
                    let mut ed = Editor::default();
                    ed.set_wrap_override(self.editors.get(&id).and_then(Editor::wrap_override));
                    self.editor_options.for_doc(d).apply(
                        &mut ed,
                        d,
                        viewport::columns(self.bounds.width, !self.minimap_hidden),
                    );
                    self.editors.insert(id, ed);
                    if self.tabs.active == Some(id) {
                        self.clear_find_scope();
                        if !self.ui.find_mode.get_untracked().is_empty() {
                            self.count_matches();
                        }
                    }
                    self.labels();
                }
            }
            Ok(Answer::Index(ranges)) => {
                page.summary = format!("{} match spans", ranges.len());
                page.matches = ranges.into();
            }
            Err(error) => page.summary = error,
        }
        if remember {
            self.remember();
        }
        if self.tabs.active == Some(id) || self.panes.other == Some(id) {
            self.render(false);
        }
    }

    fn search_snapshot(&self) -> Input {
        let (_, open) = self.search_inputs();
        Input::Files(self.root.clone(), open, self.search_editors.excludes())
    }

    fn run_search_editor(&mut self, automatic: bool) -> Result<(), String> {
        let doc = self.tabs.current().ok_or("Open a search editor")?;
        let cfg = doc.search_config().ok_or("Open a search editor")?;
        if cfg.query.is_empty() {
            return Err("Enter a search term".into());
        }
        if doc.search_body_changed() {
            if automatic {
                let page = self.search_editors.pages.entry(doc.id).or_default();
                page.summary = "Edited results · Run Search to replace".into();
                self.sync_search_editor();
                return Ok(());
            }
            if MessageDialog::new()
                .set_title("Devet")
                .set_description(
                    "Replace edited search results? This clears the result editor's undo history.",
                )
                .set_buttons(MessageButtons::OkCancel)
                .show()
                != MessageDialogResult::Ok
            {
                return Ok(());
            }
        }
        let delay = if automatic {
            self.search_editors
                .settings
                .get("search.searchOnTypeDebouncePeriod")
                .and_then(|v| v.as_u64())
                .unwrap_or(300)
                .min(10000)
        } else {
            0
        };
        let input = if delay == 0 {
            self.search_snapshot()
        } else {
            Input::Delay
        };
        self.search_editors.schedule(&self.bus, doc, input, delay);
        self.sync_search_editor();
        Ok(())
    }

    fn open_search_editor(&mut self, cmd: &str) -> Result<(), String> {
        let view = matches!(
            cmd,
            "search.action.openNewEditorFromView" | "search.action.openInEditor"
        );
        let reuse = cmd == "search.action.openEditor";
        let focus_results = cmd == "search.action.openInEditor";
        let existing = self
            .tabs
            .docs
            .iter()
            .rev()
            .find(|d| reuse && d.search_config().is_some())
            .map(|d| (d.id, d.search_config().unwrap().clone()));
        let defaults = &self.search_editors;
        let context = defaults.context();
        let seed = defaults
            .settings
            .get("editor.find.seedSearchStringFromSelection")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let mut config = if let Some((_, ref cfg)) = existing {
            cfg.clone()
        } else if view {
            let opts = self.ui.search_options.get_untracked();
            Config {
                query: self.ui.query.get_untracked(),
                include: self.ui.batch.include.get_untracked(),
                exclude: self.ui.batch.exclude.get_untracked(),
                details: self.ui.batch.details.get_untracked(),
                case_sensitive: opts.case,
                whole_word: opts.word,
                regex: opts.regex,
                ..Config::default()
            }
        } else if defaults
            .settings
            .get("search.searchEditor.reusePriorSearchConfiguration")
            .and_then(|v| v.as_bool())
            == Some(true)
        {
            defaults.previous.clone().unwrap_or_default()
        } else {
            Config::default()
        };
        if existing.is_none()
            && let Some(n) = context
        {
            config.context = n;
        }
        if !view
            && !self.is_search_editor()
            && let Some((doc, ed)) = self.active()
            && let Some(query) = find::seed(doc, ed, if reuse { &seed } else { "" })
        {
            config.query = query;
        }
        if let Some((id, _)) = existing {
            self.tabs.select(id);
            self.tabs
                .docs
                .iter_mut()
                .find(|d| d.id == id)
                .unwrap()
                .set_search_config(config.clone());
        } else {
            self.tabs.new_search(config.clone(), "");
        }
        self.show(None);
        if !focus_results {
            self.focus(Focus::EditorQuery);
        }
        if !config.query.is_empty() && (view || self.search_editors.on_type()) {
            self.run_search_editor(!view)?;
        }
        Ok(())
    }

    pub(super) fn search_editor_input(&mut self, _target: Focus) -> Result<(), String> {
        if !self.is_search_editor() {
            return Ok(());
        }
        self.configure_search_editor(self.ui.search_editor.config(), false)
    }

    fn configure_search_editor(&mut self, cfg: Config, force: bool) -> Result<(), String> {
        if cfg.query.contains('\0')
            || [&cfg.include, &cfg.exclude]
                .iter()
                .any(|s| s.contains(['\0', '\n', '\r']))
        {
            self.ui.search_editor.reset();
            self.sync_search_editor();
            return Err("Search filters must occupy a single line".into());
        }
        let doc = self.tabs.current().ok_or("Open a search editor")?;
        let id = doc.id;
        let old = doc.search_config().ok_or("Open a search editor")?;
        if old == &cfg {
            return Ok(());
        }
        let visibility_only = cfg.details != old.details
            && (Config {
                details: cfg.details,
                ..old.clone()
            }) == cfg;
        let doc = self.tabs.docs.iter_mut().find(|d| d.id == id).unwrap();
        doc.set_search_config(cfg.clone());
        self.search_editors.previous = Some(cfg.clone());
        let page = self.search_editors.pages.entry(id).or_default();
        page.revision = doc.revision;
        if !visibility_only {
            page.pending = None;
            page.matches = Arc::default();
            page.summary = if cfg.query.is_empty() {
                "Enter a search term"
            } else {
                "Run to update results"
            }
            .into();
        }
        self.labels();
        if !visibility_only && !cfg.query.is_empty() && (force || self.search_editors.on_type()) {
            self.run_search_editor(true)?;
        }
        self.render(false);
        Ok(())
    }

    fn step_search_editor(&mut self, backward: bool) -> Result<(), String> {
        let ranges = self.search_decorations(self.tabs.active);
        if ranges.is_empty() {
            return Err("No search matches available".into());
        }
        let (d, ed) = self.active().ok_or("Open a search editor")?;
        let from = ed.head.min(ed.anchor);
        let n = if backward {
            ranges
                .partition_point(|r| r.start < from)
                .checked_sub(1)
                .unwrap_or(ranges.len() - 1)
        } else {
            ranges.partition_point(|r| r.start <= from) % ranges.len()
        };
        ed.select_search_matches(d, &ranges[n..=n])?;
        self.focus(Focus::Code);
        self.render(true);
        self.status(format!("Match {} of {}", n + 1, ranges.len()));
        Ok(())
    }

    pub(super) fn search_editor_command(&mut self, cmd: &str) -> Result<(), String> {
        if cmd == "cleanSearchEditorState" {
            self.search_editors.clear_history();
            self.remember_checked().map_err(|e| e.to_string())?;
            self.status("Saved search editor configuration cleared");
            return Ok(());
        }
        if cmd.starts_with("search.action.open") {
            return self.open_search_editor(cmd);
        }
        if !self.is_search_editor() {
            return Err("Open a search editor first".into());
        }
        let d = self.tabs.current().unwrap();
        let id = d.id;
        let mut c = d.search_config().unwrap().clone();
        match cmd {
            "rerunSearchEditorSearch" => return self.run_search_editor(false),
            "searchEditor.focusQuery" => self.focus(Focus::EditorQuery),
            "searchEditor.cancel" => {
                if let Some(p) = self.search_editors.pages.get_mut(&id)
                    && p.pending.take().is_some()
                {
                    p.summary = "Cancelled".into();
                }
                self.sync_search_editor();
            }
            "searchEditor.next" | "searchEditor.previous" => {
                return self.step_search_editor(cmd == "searchEditor.previous");
            }
            "selectAllSearchEditorMatches" => {
                let matches = self.search_decorations(Some(id));
                if matches.is_empty() {
                    return Err("No search matches available".into());
                }
                let (doc, ed) = self.active().unwrap();
                ed.select_search_matches(doc, &matches)?;
                self.focus(Focus::Code);
                self.render(true);
            }
            "search.searchEditor.action.deleteFileResults" => {
                let (doc, ed) = self.active().unwrap();
                ed.delete_search_blocks(doc)?;
                self.focus(Focus::Code);
                self.edited();
            }
            "searchEditor.open" | "searchEditor.openSide" => {
                let byte = self.editors.get(&id).map_or(0, |ed| ed.anchor.min(ed.head));
                let loc = engine::location(&self.root, &d.text, byte)?;
                return self.open_search_source(loc, cmd == "searchEditor.openSide", false);
            }
            _ => {
                let page = self.search_editors.pages.entry(id).or_default();
                match cmd {
                    "searchEditor.case" => c.case_sensitive ^= true,
                    "searchEditor.word" => c.whole_word ^= true,
                    "searchEditor.regex" => c.regex ^= true,
                    "searchEditor.details" => c.details ^= true,
                    "searchEditor.ignores" => c.use_ignores ^= true,
                    "searchEditor.onlyOpen" => c.only_open ^= true,
                    "searchEditor.moreContext" => c.context = c.context.saturating_add(1).min(1000),
                    "searchEditor.lessContext" => c.context = c.context.saturating_sub(1),
                    "searchEditor.toggleContext" => {
                        if c.context > 0 {
                            page.context = c.context;
                            c.context = 0;
                        } else {
                            c.context = page.context.max(1);
                        }
                    }
                    "searchEditor.historyNext" | "searchEditor.historyPrevious" => {
                        let h = &self.search_history.saved;
                        let (list, value) = match self.focus {
                            Focus::EditorInclude => (&h.include, &mut c.include),
                            Focus::EditorExclude => (&h.exclude, &mut c.exclude),
                            _ => (&h.search, &mut c.query),
                        };
                        let index = list.iter().position(|s| s == value).unwrap_or(list.len());
                        *value = if cmd == "searchEditor.historyPrevious" {
                            list.get(index.saturating_sub(1))
                                .cloned()
                                .unwrap_or_else(|| value.clone())
                        } else {
                            list.get(index + 1).cloned().unwrap_or_default()
                        };
                    }
                    _ => return Err("Unknown search editor command".into()),
                }
                if !c.details && matches!(self.focus, Focus::EditorInclude | Focus::EditorExclude) {
                    self.focus(Focus::EditorQuery);
                }
                return self.configure_search_editor(c, !cmd.starts_with("searchEditor.history"));
            }
        }
        Ok(())
    }

    pub(super) fn search_editor_click(&mut self, byte: usize, click_count: u8) -> bool {
        if !self.is_search_editor() {
            return false;
        }
        let setting = |key: &str| {
            self.search_editors
                .settings
                .get(key)
                .and_then(|v| v.as_str())
        };
        let double = setting("search.searchEditor.doubleClickBehaviour").unwrap_or("goToLocation");
        match click_count {
            1 if setting("search.searchEditor.singleClickBehaviour") == Some("peekDefinition") => {}
            2 if double != "selectWord" => {}
            _ => return false,
        }
        let doc = self.tabs.current().unwrap();
        let Ok(loc) = engine::location(&self.root, &doc.text, byte) else {
            return false;
        };
        let peek = click_count == 1 || loc.expected.is_none();
        let side = double != "goToLocation";
        self.editors
            .entry(doc.id)
            .or_default()
            .set_head(byte, false);
        self.focus(Focus::Code);
        if let Err(error) = self.open_search_source(loc, side, peek) {
            self.status(error);
            self.render(false);
        }
        true
    }

    fn open_search_source(
        &mut self,
        loc: engine::Location,
        side: bool,
        peek: bool,
    ) -> Result<(), String> {
        let engine::Location {
            path,
            line,
            column,
            expected,
        } = loc;
        // A saved search is user-editable. Treat its rows as untrusted labels
        // and verify the exact source snapshot that we are about to display.
        workspace::ops::check_resource(&self.root, &path)?;
        if devet_search_document::is_search(&path) {
            return Err("Cannot follow nested search documents".into());
        }
        let opened = self.tabs.find_path(&path);
        let raw = if opened.is_none() {
            Some(workspace::read(&path)?)
        } else {
            None
        };
        let text = match &raw {
            Some(s) => s
                .strip_prefix('\u{feff}')
                .unwrap_or(s)
                .replace("\r\n", "\n")
                .replace('\r', "\n"),
            None => self
                .tabs
                .docs
                .iter()
                .find(|d| Some(d.id) == opened)
                .unwrap()
                .text
                .clone(),
        };
        if let Some(expected) = expected
            && text.split('\n').nth(line.saturating_sub(1)) != Some(expected.as_str())
        {
            return Err("Source line changed · Run the search again".into());
        }
        if peek {
            let start = line.saturating_sub(3);
            let rows = text
                .split('\n')
                .enumerate()
                .skip(start)
                .take(6)
                .map(|(i, row)| {
                    format!(
                        "{} {:>4}  {}",
                        if i + 1 == line { "›" } else { " " },
                        i + 1,
                        &row[..row.floor_char_boundary(row.len().min(512))]
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            return self
                .preview_search_source(format!("{}  ·  {line}:{column}", name(&path)), &rows);
        }
        if side {
            if self.panes.other.is_none() {
                self.pane_command("split");
            } else {
                self.focus_pane(!self.panes.right);
            }
        }
        if let Some(raw) = raw {
            let active = self.tabs.active;
            self.tabs.open(path.clone(), raw);
            self.tabs.active = active;
        }
        self.navigate(crate::language::Location { path, line, column });
        Ok(())
    }
}
#[cfg(test)]
#[path = "search_editor_tests.rs"]
mod tests;
