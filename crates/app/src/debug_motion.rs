//! Debug commands are tied to the session, stop, thread and selected frame
//! that produced the action. The worker rechecks the context before resuming.
use super::*;
use dap::{Motion, PausedAt, RunTarget};

impl App {
    pub(super) fn cursor_target(&self) -> Result<RunTarget, String> {
        if self.diff_open() {
            return Err("Select a source editor to run to the cursor".into());
        }
        let doc = self.tabs.current().ok_or("Open a source file first")?;
        let path = doc
            .path
            .as_ref()
            .ok_or("Save a source file before running to the cursor")?;
        let (line, column) = self
            .editors
            .get(&doc.id)
            .ok_or("Select a source editor first")?
            .cursor(doc);
        let same_line = selected(&self.debug.state)
            .filter(|f| f.source_reference == 0)
            .is_some_and(|f| f.line == line && f.path.as_ref().is_some_and(|p| same_path(p, path)));
        self.source_run_target(path, line, same_line.then_some(column))
    }

    pub(super) fn source_run_target(
        &self,
        path: &Path,
        line: usize,
        column: Option<usize>,
    ) -> Result<RunTarget, String> {
        if !path.is_file() {
            return Err("The source file is no longer available".into());
        }
        let path = self.debug.source_path(path.to_owned());
        let conflict = |o: &PointOptions| {
            !o.disabled
                && (!o.condition.is_empty()
                    || !o.hit_condition.is_empty()
                    || !o.log_message.is_empty())
        };
        if !self.debug.muted
            && (conflict(&self.debug.options(&path, line))
                || column.is_some_and(|c| {
                    self.debug
                        .settings
                        .inline
                        .get(&path)
                        .and_then(|rows| rows.get(&(line, c)))
                        .is_some_and(conflict)
                }))
        {
            return Err(
                "Run to cursor conflicts with a condition, hit count or logpoint on this line"
                    .into(),
            );
        }
        Ok(RunTarget {
            path: path.to_owned(),
            line,
            column,
        })
    }

    pub(in crate::app) fn debug_motion(
        &mut self,
        serial: u64,
        at: Option<PausedAt>,
        cmd: &str,
    ) -> Result<(), String> {
        let state = &self.debug.state;
        if serial != self.debug.serial || state.paused_at() != at {
            return Err("Debug session or paused frame changed · select the action again".into());
        }
        if cmd == "debugCancelRunTo" {
            if state.run_target.is_none() {
                return Err("No active run to cursor".into());
            }
            self.debug_control(Control::CancelRunTo)?;
            self.status("Removing the run target · execution is unchanged");
            return Ok(());
        }
        if state.motion_pending || state.restart_pending || state.run_target.is_some() {
            return Err("A debug action is already in progress".into());
        }
        if cmd == "debugRestart" {
            return self.review_restart();
        }
        if cmd == "debugRunToCursor"
            && self.debug.client.is_none()
            && matches!(state.phase, Phase::Idle | Phase::Ended)
        {
            let target = self.cursor_target()?;
            self.panel = "debugging";
            self.layout();
            self.focus(Focus::Code);
            self.debug_sidebar();
            return self.start_debugger(Some(target));
        }
        let at = at.ok_or("Pause the program and select a thread first")?;
        let kind = match cmd {
            "debugStepIntoTarget" => return self.request_step_targets(at),
            "debugRunToCursor" => {
                let target = self.cursor_target()?;
                self.debug_control(Control::RunTo { at, target })?;
                self.status("Verifying the cursor breakpoint…");
                return Ok(());
            }
            "debugRestartFrame" if !state.can_restart_frame() => {
                return Err("The adapter cannot restart this frame".into());
            }
            "debugRestartFrame" => Motion::RestartFrame,
            "debugStepBack" | "debugReverseContinue" if !state.supports_step_back => {
                return Err("This adapter does not support reverse execution".into());
            }
            "debugStepBack" => Motion::StepBack,
            "debugReverseContinue" => Motion::ReverseContinue,
            "debugStart" | "debugNext" | "debugIn" | "debugOut" => return self.debug_cmd(cmd),
            _ => return Err("Unknown debug action".into()),
        };
        self.debug_control(Control::Motion { at, kind })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_frame_line_uses_a_utf16_source_column() {
        let tmp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let file = tmp.path().join("demo.rs");
        std::fs::write(&file, "fn main(){\n    /*🦀*/ call();\n}\n").unwrap();
        let mut app = create(&win, tmp.path());
        app.open(file.clone(), Some((2, 12))).unwrap();
        assert_eq!(app.cursor_target().unwrap().column, None);
        app.debug.state = dap::Snapshot {
            phase: Phase::Paused,
            thread: Some(1),
            frame: Some(0),
            stop_id: 3,
            frames: vec![dap::Frame {
                id: 0,
                path: Some(file.clone()),
                line: 2,
                ..Default::default()
            }],
            ..Default::default()
        };
        let target = app.cursor_target().unwrap();
        assert_eq!(
            target,
            RunTarget {
                path: file.clone(),
                line: 2,
                column: Some(12)
            }
        );
        app.debug.state.frames[0].line = 1;
        assert_eq!(app.cursor_target().unwrap().column, None);
        for opts in [
            PointOptions {
                log_message: "value".into(),
                ..Default::default()
            },
            PointOptions {
                condition: "value > 0".into(),
                ..Default::default()
            },
            PointOptions {
                hit_condition: "2".into(),
                ..Default::default()
            },
        ] {
            app.debug.set_options(&file, 2, opts);
            assert!(app.cursor_target().is_err());
        }
        app.tabs.new_file();
        app.show(None);
        assert!(app.cursor_target().unwrap_err().contains("Save"));
    }

    #[test]
    fn old_frame_actions_do_not_retarget_the_current_session() {
        let tmp = tempfile::tempdir().unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, tmp.path());
        app.reset_debugger();
        let serial = app.debug.serial;
        app.debug.state = dap::Snapshot {
            session_id: serial,
            phase: Phase::Paused,
            stop_id: 7,
            thread: Some(5),
            frame: Some(7),
            frames: vec![dap::Frame {
                id: 7,
                can_restart: Some(false),
                ..Default::default()
            }],
            supports_restart_frame: true,
            ..Default::default()
        };
        let at = app.debug.state.paused_at().unwrap();
        for (sid, stale) in [
            (serial - 1, at),
            (serial, PausedAt { stop_id: 6, ..at }),
            (serial, PausedAt { thread: 4, ..at }),
            (
                serial,
                PausedAt {
                    frame: Some(11),
                    ..at
                },
            ),
        ] {
            for cmd in [
                "debugStepBack",
                "debugRestartFrame",
                "debugRestart",
                "debugRunToCursor",
                "debugNext",
                "debugStart",
            ] {
                let result = app.act(Action::DebugMotion(sid, Some(stale), cmd));
                assert!(result.unwrap_err().contains("changed"));
            }
        }
        assert!(
            app.cmd("debugRestartFrame")
                .unwrap_err()
                .contains("cannot restart")
        );
        assert!(
            app.cmd("debugReverseContinue")
                .unwrap_err()
                .contains("reverse")
        );
        app.debug.state.motion_pending = true;
        assert!(app.cmd("debugStepBack").unwrap_err().contains("progress"));
        assert!(app.debug.client.is_none());
    }
}
