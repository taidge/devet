//! Resolve source references only through the adapter that supplied them.
//! A virtual source never gets a writable tab, a disk path or an LSP document.
use super::*;
use dap::{Script, StackKey};

const PICK: &str = "debugScriptPick";
const STALE: &str = "Loaded scripts changed. Select a script again.";
const PAGE: usize = 100;

#[derive(Default)]
pub(super) struct Requests {
    token: u64,
    pending: Option<Pending>,
    query: String,
    start: usize,
}

struct Pending {
    session: u64,
    restart: u64,
    navigation: u64,
    preview_epoch: u64,
    script: Script,
    target: Target,
}

#[derive(Clone, Copy)]
enum Target {
    Script,
    Console(usize, usize),
    Frame(StackKey, usize, usize),
}

fn clean(s: &str) -> String {
    s.replace(char::is_control, " ")
}

fn label(script: &Script) -> String {
    let name = if script.name.trim().is_empty() {
        script.path.as_deref().map(name).unwrap_or_default()
    } else {
        script.name.clone()
    };
    let name = clean(&name);
    match (script.reference > 0, name.is_empty()) {
        (true, false) => format!("{name} · #{}", script.reference),
        (true, true) => format!("Source #{}", script.reference),
        _ => name,
    }
}

fn valid(debug: &Debugger, session: u64) -> bool {
    session == debug.serial
        && session == debug.state.session_id
        && matches!(debug.state.phase, Phase::Running | Phase::Paused)
        && !debug.state.restart_pending
        && !debug.stopping
}

impl App {
    pub(super) fn script_command(&mut self, cmd: &str) -> Result<(), String> {
        if cmd == "debugScripts" {
            self.panel = "debugging";
            self.ui.debug.show_scripts();
            self.layout();
            self.ui.debug.reveal_scripts(&self.scope);
            return Ok(());
        }
        let state = &self.debug.state;
        let session = state.session_id;
        let revision = state.scripts.revision;
        if !valid(&self.debug, session) {
            return Err("Start a debug session to browse loaded scripts".into());
        }
        if cmd == PICK {
            self.debug.scripts.start = 0;
            self.debug_prompt(PICK, String::new(), Prompt::Scripts(session, revision));
            Ok(())
        } else {
            self.debug_script(session, revision, None)
        }
    }

    pub(in crate::app) fn debug_script(
        &mut self,
        session: u64,
        revision: u64,
        index: Option<usize>,
    ) -> Result<(), String> {
        let list = &self.debug.state.scripts;
        if !valid(&self.debug, session) || revision != list.revision {
            return Err(STALE.into());
        }
        let Some(index) = index else {
            if !list.supported {
                return Err("The adapter does not support listing loaded scripts".into());
            }
            if list.pending {
                return Err("Already loading scripts…".into());
            }
            self.debug_control(Control::LoadedSources)?;
            if self.ui.palette.get_untracked() != PICK {
                self.script_command("debugScripts")?;
            }
            // The panel and picker display the worker's pending state. A fast
            // adapter can finish before its first snapshot reaches the UI.
            return Ok(());
        };
        let script = list.items.get(index).ok_or(STALE)?.clone();
        self.dismiss_script_picker();
        self.debug.scripts.pending = None;
        if script.reference > 0 {
            return self.request_script(script, Target::Script);
        }
        let path = script.path.ok_or("No source available for this script")?;
        self.open(self.root.join(path), None)
    }

    // Returns true when opening a local editor already repainted the workbench.
    pub(super) fn reveal_frame_source(&mut self, frame: &dap::Frame) -> Result<bool, String> {
        let (line, column) = (frame.line.max(1), frame.column.max(1));
        if frame.source_reference > 0 {
            let key = self
                .debug
                .state
                .stack_key()
                .ok_or("Select a paused thread")?;
            let script = Script {
                name: frame.source_name.clone(),
                path: frame.path.clone(),
                reference: frame.source_reference,
                origin: frame.origin.clone(),
            };
            self.request_script(script, Target::Frame(key, line, column))?;
        } else if let Some(path) = frame.path.as_ref().filter(|p| p.is_file()) {
            self.debug.scripts.pending = None;
            self.open(path.clone(), Some((line, column)))?;
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) fn open_console_source(
        &mut self,
        script: Script,
        line: usize,
        column: usize,
    ) -> Result<(), String> {
        self.request_script(script, Target::Console(line, column))
    }

    fn request_script(&mut self, script: Script, target: Target) -> Result<(), String> {
        let session = self.debug.serial;
        if !valid(&self.debug, session) {
            return Err(STALE.into());
        }
        let token = self.debug.scripts.token.wrapping_add(1);
        self.debug_control(Control::Source {
            token,
            script: script.clone(),
        })?;
        self.status(format!("Loading {}…", label(&script)));
        self.debug.scripts.token = token;
        self.debug.scripts.pending = Some(Pending {
            session,
            script,
            target,
            restart: self.debug.state.restart_count,
            navigation: self.comparison,
            preview_epoch: self.ui.snapshot.epoch.get_untracked(),
        });
        Ok(())
    }

    pub(super) fn sync_script_requests(&mut self, changed: bool, moved: bool, restarted: bool) {
        let gone = restarted || !valid(&self.debug, self.debug.serial);
        if gone
            || moved
                && self
                    .debug
                    .scripts
                    .pending
                    .as_ref()
                    .is_some_and(|p| matches!(p.target, Target::Frame(..)))
        {
            self.debug.scripts.pending = None;
        }
        if (gone && self.script_snapshot_open()) || (moved && self.script_execution_open()) {
            self.close_standalone_snapshot();
        }
        if restarted {
            self.dismiss_script_picker();
        } else if changed {
            self.script_choices();
        }
    }

    pub(super) fn finish_script_request(&mut self) {
        let state = &self.debug.state;
        let Some(reply) = state
            .scripts
            .reply
            .as_ref()
            .filter(|r| r.token == self.debug.scripts.token)
        else {
            return;
        };
        let Some(pending) = self.debug.scripts.pending.take() else {
            return;
        };
        if !valid(&self.debug, pending.session)
            || state.restart_count != pending.restart
            || reply.reference != pending.script.reference
            || pending.navigation != self.comparison
            || pending.preview_epoch != self.ui.snapshot.epoch.get_untracked()
            || !self.ui.palette.get_untracked().is_empty()
            || self.process_open()
            || matches!(pending.target, Target::Frame(key, ..) if state.stack_key() != Some(key) || state.motion_pending)
        {
            return;
        }
        let name = label(&pending.script);
        match &reply.content {
            Ok(text) => {
                let title = format!("Debug · {name}");
                let position = match pending.target {
                    Target::Script => None,
                    Target::Frame(_, line, column) | Target::Console(line, column) => {
                        Some((line, column))
                    }
                };
                self.open_script_snapshot(
                    title,
                    text.clone(),
                    position,
                    matches!(pending.target, Target::Frame(..)),
                );
            }
            Err(reason) => self.status(format!("Cannot open {name} · {}", clean(reason))),
        }
    }

    pub(in crate::app) fn dismiss_script_picker(&mut self) {
        if self.ui.palette.get_untracked() != PICK {
            return;
        }
        self.debug.prompt = None;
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
    }

    pub(in crate::app) fn script_page(
        &mut self,
        session: u64,
        revision: u64,
        query: String,
        start: usize,
    ) -> Result<(), String> {
        if self.ui.palette.get_untracked() != PICK
            || self.ui.filter.get_untracked() != query
            || !valid(&self.debug, session)
            || self.debug.state.scripts.revision != revision
            || start >= self.debug.state.scripts.items.len()
        {
            return Err(STALE.into());
        }
        self.debug.scripts.start = start;
        self.choice = 0;
        self.script_choices();
        Ok(())
    }

    pub(super) fn script_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != PICK {
            return false;
        }
        let Some(Prompt::Scripts(session, rev)) = self.debug.prompt else {
            self.dismiss_script_picker();
            return true;
        };
        if !valid(&self.debug, session) {
            self.dismiss_script_picker();
            return true;
        }
        let list = &self.debug.state.scripts;
        let revision = list.revision;
        let input = self.ui.filter.get_untracked();
        let picker = &mut self.debug.scripts;
        if input != picker.query || rev != revision {
            self.debug.prompt = Some(Prompt::Scripts(session, revision));
            picker.start = 0;
            picker.query.clone_from(&input);
            self.choice = 0;
        }
        let query = input.to_lowercase().replace('\\', "/");
        let terms: Vec<_> = query.split_whitespace().collect();
        let mut rows = vec![];
        let mut count = 0;
        for (i, script) in list.items.iter().enumerate() {
            let label = label(script);
            let path = script
                .path
                .as_deref()
                .map(|p| relative(&self.root, p))
                .unwrap_or_default();
            let detail = clean(&if script.origin.is_empty() {
                path
            } else if path.is_empty() {
                script.origin.clone()
            } else {
                format!("{path} · {}", script.origin)
            });
            if !terms.is_empty() {
                let full = script
                    .path
                    .as_deref()
                    .unwrap_or_else(|| Path::new(""))
                    .to_string_lossy();
                let key = format!("{label} {detail} {full}")
                    .replace('\\', "/")
                    .to_lowercase();
                if !terms.iter().all(|w| key.contains(w)) {
                    continue;
                }
            }
            count += 1;
            if count <= picker.start {
                continue;
            }
            if rows.len() == PAGE {
                break;
            }
            rows.push(item(
                label,
                detail,
                Action::DebugScript(session, revision, Some(i)),
            ));
        }
        let page = |start: usize| Action::ScriptPage(session, revision, input.clone(), start);
        if count > picker.start + PAGE {
            rows.push(item(
                "Next scripts".into(),
                format!("After {}", picker.start + PAGE),
                page(picker.start + PAGE),
            ));
        }
        if picker.start > 0 {
            rows.push(item(
                "Previous scripts".into(),
                format!("Before {}", picker.start + 1),
                page(picker.start.saturating_sub(PAGE)),
            ));
        }
        if list.pending {
            rows.push(item(
                "Loading scripts…".into(),
                String::new(),
                Action::DebugStepNotice,
            ));
        } else if list.supported {
            let label = if list.error.is_empty() {
                "Refresh Loaded Scripts"
            } else {
                "Retry Loading Scripts"
            };
            rows.push(item(
                label.into(),
                clean(&list.error),
                Action::DebugScript(session, revision, None),
            ));
        } else if list.items.is_empty() {
            rows.push(item(
                "Adapter does not list loaded scripts".into(),
                "Source references can still open from the call stack".into(),
                Action::DebugStepNotice,
            ));
        }
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = !matches!(row.action, Action::DebugStepNotice);
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }
}

fn item(label: String, detail: String, action: Action) -> Item {
    Item {
        label,
        detail,
        icon: if matches!(action, Action::DebugScript(_, _, Some(_))) {
            "file"
        } else {
            "info"
        }
        .into(),
        action,
        depth: 0,
        active: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_and_filter_preserve_script_identity() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, root.path());
        app.debug.serial = 5;
        app.debug.state.session_id = 5;
        app.debug.state.phase = Phase::Running;
        app.debug.state.scripts.items = Arc::new(
            (1..=230)
                .map(|reference| Script {
                    reference,
                    name: "script.rs".into(),
                    origin: format!("module-{reference}"),
                    path: None,
                })
                .collect(),
        );
        app.cmd(PICK).unwrap();
        let rows = app.ui.choices;
        let choices = || rows.get_untracked();
        let next = choices()[PAGE].action.clone();
        app.act(next.clone()).unwrap();
        assert!(choices()[0].action == Action::DebugScript(5, 0, Some(PAGE)));
        app.act(choices()[PAGE].action.clone()).unwrap();
        assert_eq!(choices().len(), 31);
        app.act(choices()[30].action.clone()).unwrap();
        assert!(choices()[0].action == Action::DebugScript(5, 0, Some(PAGE)));
        app.act(Action::Filter("module-222 #222".into())).unwrap();
        assert!(app.act(next).is_err());
        assert_eq!(choices().len(), 1);
        assert!(choices()[0].action == Action::DebugScript(5, 0, Some(221)));
        app.debug.state.phase = Phase::Ended;
        app.sync_script_requests(true, false, false);
        assert!(app.ui.palette.get_untracked().is_empty());
    }

    #[test]
    fn delayed_reply_cannot_steal_focus_from_a_new_tab_or_a_new_stop() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, root.path());
        app.debug.serial = 2;
        app.debug.state.session_id = 2;
        app.debug.state.phase = Phase::Paused;
        app.debug.state.thread = Some(5);
        app.debug.state.frame = Some(1);
        let key = app.debug.state.stack_key().unwrap();
        let begin = |app: &mut App| {
            app.debug.scripts.token += 1;
            app.debug.scripts.pending = Some(Pending {
                session: 2,
                restart: 0,
                navigation: app.comparison,
                preview_epoch: 0,
                script: Script {
                    reference: 12,
                    ..Default::default()
                },
                target: Target::Frame(key, 2, 4),
            });
            app.debug.state.scripts.reply = Some(Arc::new(dap::ScriptReply {
                token: app.debug.scripts.token,
                reference: 12,
                mime: String::new(),
                content: Ok("generated\n🧪中target".into()),
            }));
        };
        begin(&mut app);
        app.cmd("new").unwrap();
        app.finish_script_request();
        assert!(!app.script_snapshot_open());
        begin(&mut app);
        app.debug.state.stop_id += 1;
        app.finish_script_request();
        assert!(!app.script_snapshot_open());
        app.debug.state.stop_id -= 1;
        begin(&mut app);
        app.finish_script_request();
        assert!(app.script_execution_open());
        assert_eq!(app.ui.snapshot.position.get_untracked(), "Ln 2, Col 4");
        assert!(app.cmd("save").is_err());
        app.cmd("find").unwrap();
        set(app.ui.snapshot.query, "target".into());
        app.snapshot_query().unwrap();
        assert_eq!(app.merge_selected(), Some("target"));
        app.sync_script_requests(true, true, false);
        assert!(!app.script_snapshot_open());
        assert!(app.tabs.current().unwrap().text.is_empty());
    }
}
