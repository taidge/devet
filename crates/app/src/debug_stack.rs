//! Navigate the selected thread without changing focus or evaluating watches
//! while an additional stack page is being fetched.
use super::*;
use dap::{PausedAt, StackAction, StackKey};
const PICK: &str = "debugStackPick";
const STALE: &str = "Call stack changed. Choose a frame again.";
pub(super) struct Advance {
    session: u64,
    key: StackKey,
    offset: usize,
}
fn clean(s: &str) -> String {
    s.replace(char::is_control, " ")
}

fn stack_line(frame: &dap::Frame) -> String {
    let name = clean(&frame.name);
    let source = frame
        .path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| frame.source_name.clone());
    if source.is_empty() || source == "Unknown Source" {
        name
    } else {
        format!("{name} ({}:{})", clean(&source), frame.line)
    }
}

impl App {
    pub(super) fn stack_status(&self) {
        let s = &self.debug.state;
        let n = s.frames.len();
        if !s.stack.error.is_empty() {
            self.status(clean(&s.stack.error));
        } else if let Some(total) = s.stack.total {
            self.status(format!("Call stack · {n} of {total} frames loaded"));
        } else {
            self.status(format!("Call stack · {n} frames loaded"));
        }
    }
    pub(super) fn debug_stack_text(&self, session: u64, at: PausedAt) -> Result<String, String> {
        if !self.same_pause(session, at) || self.debug.state.frames.is_empty() {
            return Err("Pause the program and select a thread with a call stack".into());
        }
        Ok(self
            .debug
            .state
            .frames
            .iter()
            .map(stack_line)
            .collect::<Vec<_>>()
            .join("\n"))
    }

    pub(in crate::app) fn copy_debug_stack(
        &self,
        session: u64,
        key: StackKey,
    ) -> Result<(), String> {
        if self.debug.state.stack_key() != Some(key) {
            return Err(STALE.into());
        }
        let content = self.debug_stack_text(session, key.at)?;
        arboard::Clipboard::new()
            .and_then(|mut c| c.set_text(content))
            .map_err(|e| format!("Clipboard: {e}"))?;
        let count = self.debug.state.frames.len();
        self.status(format!("Copied {count} loaded stack frames"));
        Ok(())
    }

    pub(super) fn stack_command(&mut self, cmd: &str) -> Result<(), String> {
        let s = &self.debug.state;
        let session = s.session_id;
        let key = s
            .stack_key()
            .ok_or("Pause the program and select a thread first")?;
        if !self.same_pause(session, key.at) || s.value_pending() {
            return Err("Wait for the current debug action to finish".into());
        }
        if cmd == PICK {
            self.debug.advance_stack = None;
            self.debug_prompt(PICK, String::new(), Prompt::Stack(session, key));
            return Ok(());
        }
        let frames = &s.frames;
        let current = frames.iter().position(|f| Some(f.id) == s.frame);
        let action = match cmd {
            "debugStackMore" => {
                if s.stack.pending {
                    return Err("Loading stack frames…".into());
                }
                if !s.stack.more {
                    return Err("No more frames available".into());
                }
                StackAction::More(frames.len())
            }
            "debugStackNext" => {
                let start = current.map_or(0, |i| i + 1);
                if let Some(frame) = frames[start..].iter().find(|f| !f.is_label) {
                    StackAction::Frame(frame.id)
                } else if s.stack.more && !s.stack.pending {
                    let advance = Advance {
                        session,
                        key,
                        offset: frames.len(),
                    };
                    self.debug_stack_action(session, key, StackAction::More(advance.offset))?;
                    self.debug.advance_stack = Some(advance);
                    return Ok(());
                } else {
                    return Err(if s.stack.pending {
                        "Loading stack frames…"
                    } else {
                        "No next stack frame"
                    }
                    .into());
                }
            }
            "debugStackPrevious" => StackAction::Frame(
                frames[..current.unwrap_or(0)]
                    .iter()
                    .rev()
                    .find(|f| !f.is_label)
                    .ok_or("No previous stack frame")?
                    .id,
            ),
            "debugStackTop" => StackAction::Frame(
                frames
                    .iter()
                    .find(|f| !f.is_label)
                    .ok_or("No stack frame available")?
                    .id,
            ),
            _ => return Err("Unknown stack command".into()),
        };
        self.debug_stack_action(session, key, action)
    }

    pub(in crate::app) fn debug_stack_action(
        &mut self,
        session: u64,
        key: StackKey,
        action: StackAction,
    ) -> Result<(), String> {
        let s = &self.debug.state;
        if !self.same_pause(session, key.at) || !s.can_stack(key, action) {
            return Err(STALE.into());
        }
        if matches!(action, StackAction::More(_)) && self.debug.advance_stack.is_some() {
            return Err("Waiting for the next frame".into());
        }
        self.debug.advance_stack = None;
        if let StackAction::Frame(id) = action
            && Some(id) == s.frame
        {
            // Refocusing the same frame should reveal its source again,
            // without re-evaluating watch expressions that may have side effects.
            let f = selected(s).ok_or(STALE)?.clone();
            self.dismiss_stack_picker();
            if !self.reveal_frame_source(&f)? && f.source_reference == 0 {
                self.status(format!("No local source for {}", clean(&f.name)));
            }
            return Ok(());
        }
        self.debug_control(Control::Stack { key, action })?;
        self.ui.debug.show_stack();
        if matches!(action, StackAction::More(_)) {
            if self.ui.palette.get_untracked() != PICK {
                self.panel = "debugging";
                self.layout();
            }
            self.status("Requested more stack frames");
        } else {
            self.dismiss_stack_picker();
        }
        Ok(())
    }

    pub(in crate::app) fn dismiss_stack_picker(&mut self) {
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

    pub(super) fn stack_changed(&mut self) {
        self.stack_choices();
        let Some(advance) = self.debug.advance_stack.take() else {
            return;
        };
        let s = &self.debug.state;
        if !self.same_pause(advance.session, advance.key.at)
            || s.stack_key() != Some(advance.key)
            || s.value_pending()
        {
            return;
        }
        if s.frames.len() > advance.offset {
            if let Some(next) = s.frames[advance.offset..].iter().find(|f| !f.is_label) {
                if let Err(e) = self.debug_stack_action(
                    advance.session,
                    advance.key,
                    StackAction::Frame(next.id),
                ) {
                    self.status(e);
                }
            } else {
                self.status("No selectable frames on this page");
            }
        } else if s.stack.pending || (s.stack.more && s.stack.error.is_empty()) {
            // An older snapshot can already be on the app bus at dispatch time.
            self.debug.advance_stack = Some(advance);
        } else if !s.stack.error.is_empty() {
            self.status(clean(&s.stack.error));
        } else {
            self.status("No next stack frame");
        }
    }

    pub(super) fn stack_choices(&mut self) -> bool {
        if self.ui.palette.get_untracked() != PICK {
            return false;
        }
        let s = &self.debug.state;
        let Some(Prompt::Stack(session, key)) = self.debug.prompt else {
            self.dismiss_stack_picker();
            return true;
        };
        if !self.same_pause(session, key.at) || s.stack_key() != Some(key) || s.value_pending() {
            self.dismiss_stack_picker();
            return true;
        }
        let query = self
            .ui
            .filter
            .get_untracked()
            .replace('\\', "/")
            .to_lowercase();
        let words: Vec<_> = query.split_whitespace().collect();
        let mut rows = vec![];
        for (index, f) in s.frames.iter().enumerate().filter(|(_, f)| !f.is_label) {
            let label = format!("#{}  {}", index + 1, clean(&f.name));
            let source = f
                .path
                .as_ref()
                .map(|p| relative(&self.root, p))
                .unwrap_or_else(|| f.source_name.clone());
            let position = format!("{}:{}", f.line, f.column);
            if !words.is_empty() {
                let path = f
                    .path
                    .as_deref()
                    .unwrap_or_else(|| Path::new(""))
                    .to_string_lossy();
                let searchable = format!(
                    "{label} {path} {source} {} {} {position}",
                    f.source_name, f.origin
                )
                .replace('\\', "/")
                .to_lowercase();
                if !words.iter().all(|w| searchable.contains(w)) {
                    continue;
                }
            }
            let detail = if source.is_empty() {
                clean(&f.origin)
            } else {
                format!("{}:{position}", clean(&source))
            };
            rows.push(Item {
                label,
                detail,
                depth: 0,
                icon: if Some(f.id) == s.frame {
                    "debug"
                } else {
                    "file"
                }
                .into(),
                active: false,
                action: Action::DebugStack(session, key, StackAction::Frame(f.id)),
            });
        }
        let page = &s.stack;
        if page.pending || page.more || !page.error.is_empty() {
            let loaded = s.frames.len();
            let detail = page.total.map_or_else(
                || format!("{loaded} loaded"),
                |n| format!("{loaded} of {n}"),
            );
            let label = if page.pending {
                "Loading stack frames…".into()
            } else if page.error.is_empty() {
                "Load More Stack Frames".into()
            } else if page.more {
                format!("Retry · {}", clean(&page.error))
            } else {
                clean(&page.error)
            };
            let action = if page.more && !page.pending {
                Action::DebugStack(session, key, StackAction::More(loaded))
            } else {
                Action::DebugStepNotice
            };
            rows.push(Item {
                label,
                detail,
                action,
                depth: 0,
                icon: "info".into(),
                active: false,
            });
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

#[cfg(test)]
mod tests {
    use super::*;

    fn paused(app: &mut App) -> StackKey {
        app.debug.serial = 53;
        let path = app.root.join("stack.rs");
        app.debug.state = dap::Snapshot {
            session_id: 53,
            phase: Phase::Paused,
            stop_id: 6,
            thread: Some(12),
            frame: Some(0),
            stack: dap::StackPage {
                epoch: 1,
                more: true,
                total: Some(40),
                ..Default::default()
            },
            frames: (0..20)
                .map(|i| dap::Frame {
                    id: i,
                    name: format!("lib::worker_{i}"),
                    line: i as usize + 1,
                    column: 3,
                    path: Some(path.clone()),
                    has_source: true,
                    is_label: i == 7,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        };
        app.debug.state.stack_key().unwrap()
    }

    #[test]
    fn mounted_picker_preserves_query_through_page_load_and_retry() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        win.renderer().set_viewport(1024, 750, 1.).unwrap();
        let mut app = create(&win, root.path());
        let key = paused(&mut app);
        win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
        let cmd = |s: &str| Action::Cmd(s.into());
        app.act(cmd("commands")).unwrap();
        app.act(Action::Filter("Go to Stack Frame".into())).unwrap();
        app.act(cmd("choose")).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), PICK);
        assert_eq!(app.ui.choices.get_untracked().len(), 20);
        let query = "worker_27 stack.rs";
        app.act(Action::Filter(query.into())).unwrap();
        let more = app.ui.choices.get_untracked()[0].action.clone();
        assert!(more == Action::DebugStack(53, key, StackAction::More(20)));
        app.debug.state.stack.pending = true;
        app.stack_changed();
        assert!(app.act(more.clone()).is_err());
        app.act(cmd("choose")).unwrap();
        assert_eq!(app.ui.palette.get_untracked(), PICK);
        app.debug.state.stack.pending = false;
        app.debug.state.stack.error = "transport\nerror".into();
        app.stack_changed();
        let retry = app.ui.choices.get_untracked();
        assert!(retry[0].action == more && retry[0].label.contains("transport error"));
        app.debug.state.stack.error.clear();
        let mut row = app.debug.state.frames[0].clone();
        row.id = 27;
        row.name = "lib::worker_27".into();
        app.debug.state.frames.push(row);
        app.stack_changed();
        win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert_eq!(app.ui.filter.get_untracked(), query);
        assert!(
            app.ui.choices.get_untracked()[0].action
                == Action::DebugStack(53, key, StackAction::Frame(27))
        );
        app.debug.state.stack.epoch += 1;
        app.stack_changed();
        assert!(app.ui.palette.get_untracked().is_empty());
        assert!(app.act(Action::CopyStack(53, key)).is_err());
    }

    #[test]
    fn page_boundary_navigation_cannot_move_another_frame_or_stop() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, root.path());
        let key = paused(&mut app);
        let queue = || Advance {
            session: 53,
            key,
            offset: 20,
        };
        app.debug.advance_stack = Some(queue());
        app.stack_changed();
        assert!(app.debug.advance_stack.is_some());
        app.debug.state.stack.pending = true;
        app.stack_changed();
        assert!(app.debug.advance_stack.is_some());
        app.debug.state.frame = Some(3);
        app.stack_changed();
        assert!(app.debug.advance_stack.is_none());
        app.debug.state.frame = Some(0);
        app.debug.advance_stack = Some(queue());
        app.debug.state.stop_id += 1;
        app.stack_changed();
        assert!(app.debug.advance_stack.is_none());
        app.debug.state.stop_id -= 1;
        app.debug.advance_stack = Some(queue());
        app.debug.state.stack.pending = false;
        app.debug.state.stack.error = "Timed out".into();
        app.stack_changed();
        assert!(app.debug.advance_stack.is_none());
        assert_eq!(app.ui.status.get_untracked(), "Timed out");
    }

    #[test]
    fn reselecting_a_loaded_frame_reveals_source_without_re_evaluation() {
        let root = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, root.path());
        let key = paused(&mut app);
        let source = root.path().join("stack.rs");
        std::fs::write(&source, "  fn worker_0() {}\n").unwrap();
        app.cmd(PICK).unwrap();
        app.act(Action::Filter(source.to_string_lossy().into_owned()))
            .unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(app.debug.state.stack_key(), Some(key));
        assert!(app.ui.palette.get_untracked().is_empty());
        let (doc, ed) = app.active().unwrap();
        assert_eq!(doc.path.as_deref(), Some(source.as_path()));
        assert_eq!(ed.cursor(doc), (1, 3));
    }
}
