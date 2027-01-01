//! Native DAP restart reuses the adapter, sequence space and launch payload.
//! Some adapters ask for configuration again. Others reply directly.
use super::*;

pub(super) struct Restart {
    phase: Phase,
    thread: Option<i64>,
    old_exited: bool,
    new_process: bool,
}

impl Session {
    pub(super) fn restart(&mut self) {
        if self.ended
            || self.state.restart_pending
            || !matches!(self.state.phase, Phase::Running | Phase::Paused)
        {
            return;
        }
        if self.state.motion_pending
            || self
                .pending
                .values()
                .any(|p| matches!(p, Pending::Pause | Pending::Resume))
        {
            self.state.info = "Wait for the current debug operation before restarting".into();
            return;
        }
        if self.state.attached || !self.state.supports_restart {
            self.state.info = if self.state.attached {
                "Cannot restart an attached process"
            } else {
                "Adapter does not support restart"
            }
            .into();
            return;
        }

        let clear_data = !self.state.data_breakpoints.is_empty()
            || self
                .pending
                .values()
                .any(|p| matches!(p, Pending::SetData(_)));
        self.restart = Some(Restart {
            phase: self.state.phase.clone(),
            thread: self.state.thread,
            old_exited: false,
            new_process: false,
        });
        self.state.restart_pending = true;
        self.state.exit_code = None;
        self.reset_scripts(true);
        self.expire_console_sources();
        self.clear_locations();
        // The next packet sequence must remain strictly newer than every
        // request from the previous run, even when thread/frame IDs repeat.
        // A clear sent while muting may be superseded before the adapter
        // acknowledges it. Retry even when the new function list is empty.
        self.functions_failed |= self
            .pending
            .values()
            .any(|p| matches!(p, Pending::Functions));
        self.pending.clear();
        self.outbox.retain(|m| m["type"] != "request");
        self.clear_motion();
        self.state.threads.clear();
        self.state.thread = None;
        self.state.phase = Phase::Starting;
        self.state.info = "Restarting debugger…".into();
        self.output("Restarting debugger…");

        // Remove the synthetic source contribution *before* restart, including
        // the empty replacement for a file with no user breakpoints.
        self.configuration_sent = true;
        let armed = !self.state.triggered.is_empty();
        self.reset_triggers();
        self.cancel_run_to();
        if armed {
            self.sync_cursor_points(None, true);
        }
        for request in self.pending.values_mut() {
            *request = Pending::Cleanup;
        }
        if clear_data && self.state.supports_data {
            self.request(
                "setDataBreakpoints",
                json!({"breakpoints":[]}),
                Pending::Cleanup,
            );
        }
        if !self.state.instruction_breakpoints.is_empty() && self.state.supports_instructions {
            self.request(
                "setInstructionBreakpoints",
                json!({"breakpoints":[]}),
                Pending::Cleanup,
            );
        }
        self.inspection = inspect::Inspection::default();
        self.state.data_breakpoints.clear();
        self.invalidate_mode_bindings();
        self.prepare_configuration();
        self.initialized = false;
        self.request(
            "restart",
            json!({"arguments": self.launch.arguments}),
            Pending::Restart,
        );
    }

    fn prepare_configuration(&mut self) {
        self.configuring = false;
        self.configuration_sent = false;
        self.invalidate_source_bindings();
        self.functions_failed |= !self.bindings.is_empty();
        self.bindings.clear();
        self.state.verified_functions.clear();
    }

    pub(super) fn restart_initialized(&mut self) {
        // A late initialized following the direct-reply path still requires
        // its own breakpoint handshake. A duplicate initialized does not.
        if self.configuring && !self.initialized {
            self.prepare_configuration();
        }
    }

    pub(super) fn restart_process(&mut self) {
        if let Some(r) = &mut self.restart
            && !r.new_process
        {
            r.new_process = true;
            if !r.old_exited {
                self.flush_process_output();
            }
        }
    }

    pub(super) fn restart_exited(&mut self) -> bool {
        // An adapter may send both exited and terminated for the old process.
        // A newly observed process, continued or stopped event ends that grace.
        if let Some(r) = &mut self.restart
            && !r.new_process
            && self.state.phase == Phase::Starting
        {
            if !r.old_exited {
                r.old_exited = true;
                self.flush_process_output();
            }
            return true;
        }
        false
    }

    pub(super) fn restarted(&mut self, result: Result<(), &str>) {
        let Some(prior) = self.restart.take() else {
            return;
        };
        self.state.restart_pending = false;
        if let Err(error) = result {
            self.console_error(error);
            if prior.old_exited && !prior.new_process && self.state.phase == Phase::Starting {
                self.ended = true;
                self.state.info = error.to_owned();
                return;
            }
            // If the adapter rejected the request without moving, retrieve
            // fresh handles for the original pause. Never reuse old replies.
            if !prior.new_process && self.state.phase == Phase::Starting {
                self.state.phase = prior.phase;
                self.state.thread = prior.thread;
                if self.state.phase == Phase::Paused {
                    self.state.stop_id += 1;
                    self.threads(None);
                }
            }
        } else {
            if !prior.old_exited && !prior.new_process {
                self.flush_process_output();
            }
            self.state.restart_count += 1;
        }
        if !self.initialized {
            // No new initialized event: set breakpoints on the active session
            // without issuing an unsolicited second configurationDone.
            self.configuring = true;
            self.configuration_sent = true;
            self.refresh_breakpoints();
        }
        if self.configuration_sent
            && !self
                .pending
                .values()
                .any(|p| matches!(p, Pending::Configuration))
        {
            self.configured();
        }
        if let Err(error) = result {
            self.state.info = error.to_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn running() -> Session {
        let mut s = fixture();
        s.launch.arguments["args"] = json!(["first arg", "--count", "7"]);
        s.initialize();
        s.answer(
            "initialize",
            json!({
                "supportsRestartRequest":true,
                "supportsConfigurationDoneRequest":true,
                "supportsFunctionBreakpoints":true,
                "supportsConditionalBreakpoints":true
            }),
        );
        s.answer("launch", json!({}));
        s.event("initialized", &json!({}));
        s.answer("configurationDone", json!({}));
        assert_eq!(s.state.phase, Phase::Running);
        s
    }

    fn fail(s: &mut Session, request: &Value) {
        s.receive(
            json!({"type":"response","command":"restart","request_seq":request["seq"],
            "success":false,"message":"not available"}),
        )
        .unwrap();
    }

    #[test]
    fn native_restart_reuses_arguments_and_drops_old_frame_replies() {
        let mut s = running();
        s.output("before");
        s.control(Control::Watches {
            version: 1,
            expressions: vec!["total".into()],
        });
        s.stopped(3);
        s.answer(
            "stackTrace",
            json!({"stackFrames":[{"id":8,"name":"main"}]}),
        );
        let scopes = s.take("scopes");
        let watch = s.take("evaluate");
        let old = s.state.paused_at().unwrap();
        s.control(Control::Console {
            stop_id: old.stop_id,
            frame: 8,
            expression: "x".into(),
        });
        let console = s.take("evaluate");
        s.control(Control::Restart);
        let request = s.take("restart");
        assert_eq!(
            request["arguments"],
            json!({"arguments":{
                "program":"demo","args":["first arg","--count","7"],"console":"internalConsole"
            }})
        );
        assert_eq!(s.state.phase, Phase::Starting);
        assert!(s.state.restart_pending && s.state.frames.is_empty());
        assert!(s.state.threads.is_empty() && s.state.frame.is_none());
        s.control(Control::Restart);
        s.event("exited", &json!({"exitCode":1}));
        s.event("terminated", &json!({}));
        assert!(!s.ended && s.outbox.is_empty());
        // Some adapters stop at entry before acknowledging restart.
        s.event("stopped", &json!({"threadId":3}));
        assert!(s.state.paused_at().is_none());
        s.control(Control::Continue);
        s.reply(request.clone(), json!({}));
        s.reply(request, json!({}));
        assert_eq!(s.state.phase, Phase::Paused);
        assert_eq!(s.state.restart_count, 1);
        assert!(!s.state.restart_pending);
        s.answer("threads", json!({"threads":[{"id":3}]}));
        s.answer(
            "stackTrace",
            json!({"stackFrames":[{"id":8,"name":"main"}]}),
        );
        assert_ne!(s.state.paused_at(), Some(old));
        s.reply(
            scopes,
            json!({"scopes":[{"name":"old","variablesReference":17}]}),
        );
        s.reply(watch, json!({"result":"old"}));
        s.reply(console, json!({"result":"old"}));
        assert!(s.state.variables.is_empty());
        assert!(s.state.watches[0].value.is_none());
        assert!(s.state.console.iter().any(|r| r.text == "before"));
        assert!(!s.state.console.iter().any(|r| r.text == "old"));
        s.answer("scopes", json!({"scopes":[]}));
        s.answer("evaluate", json!({"result":"new"}));
        assert_eq!(s.state.watches[0].value.as_deref(), Some("new"));
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn initialized_before_restart_reply_waits_for_current_breakpoints() {
        let mut s = running();
        let path = s.launch.root.join("main.rs");
        s.control(Control::Points(Points::from([(path.clone(), vec![4])])));
        let stale = s.take("setBreakpoints");
        s.control(Control::Functions(vec![FunctionPoint {
            name: "main".into(),
            ..Default::default()
        }]));
        s.answer(
            "setFunctionBreakpoints",
            json!({"breakpoints":[{"verified":true}]}),
        );
        s.control(Control::Restart);
        let restart = s.take("restart");
        assert!(s.state.verified_functions.is_empty());
        let options = PointOptions {
            condition: "ready".into(),
            ..Default::default()
        };
        s.control(Control::ConfigurePoints(
            Points::from([(path.clone(), vec![4, 7])]),
            PointSettings::from([(
                path.clone(),
                BTreeMap::from([
                    (
                        4,
                        PointOptions {
                            disabled: true,
                            ..Default::default()
                        },
                    ),
                    (7, options),
                ]),
            )]),
        ));
        assert!(s.outbox.is_empty());
        s.event("initialized", &json!({}));
        s.event("initialized", &json!({}));
        s.answer(
            "setFunctionBreakpoints",
            json!({"breakpoints":[{"verified":true}]}),
        );
        let source = s.take("setBreakpoints");
        assert_eq!(source["arguments"]["lines"], json!([7]));
        assert!(s.settings.lines[&path][&4].disabled);
        assert_eq!(
            source["arguments"]["breakpoints"],
            json!([{"line":7,"condition":"ready"}])
        );
        s.reply(stale, json!({"breakpoints":[{"verified":true}]}));
        assert!(s.state.verified.is_empty() && s.outbox.is_empty());
        s.reply(source, json!({"breakpoints":[{"verified":true}]}));
        s.answer("configurationDone", json!({}));
        assert!(s.state.restart_pending && s.state.phase == Phase::Starting);
        s.reply(restart, json!({}));
        assert_eq!(s.state.phase, Phase::Running);
        assert_eq!(s.state.verified[&path], [7]);
        assert_eq!(s.state.verified_functions, ["main"]);
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn direct_reply_resends_points_and_late_initialized_only_configures_once() {
        let mut s = running();
        s.control(Control::Points(Points::from([("a.rs".into(), vec![3])])));
        s.answer("setBreakpoints", json!({"breakpoints":[{"verified":true}]}));
        s.control(Control::Restart);
        s.answer("restart", json!({}));
        s.answer("setBreakpoints", json!({"breakpoints":[{"verified":true}]}));
        assert!(s.outbox.is_empty());
        s.event("initialized", &json!({}));
        s.answer("setBreakpoints", json!({"breakpoints":[{"verified":true}]}));
        s.answer("configurationDone", json!({}));
        s.event("initialized", &json!({}));
        assert!(s.outbox.is_empty());
        s.control(Control::Restart);
        s.answer("restart", json!({}));
        assert_eq!(s.state.restart_count, 2);
        s.event("terminated", &json!({}));
        assert!(s.ended);
    }

    #[test]
    fn failed_restart_restores_pause_and_does_not_rearm_a_temporary_target() {
        let mut s = running();
        s.stopped(3);
        s.take("stackTrace");
        let at = s.state.paused_at().unwrap();
        s.control(Control::RunTo {
            at,
            target: RunTarget {
                path: "tmp.rs".into(),
                line: 12,
                column: None,
            },
        });
        let old = s.take("setBreakpoints");
        s.control(Control::Restart);
        assert!(s.state.run_target.is_none());
        let cleanup = s.take("setBreakpoints");
        assert_eq!(cleanup["arguments"]["breakpoints"], json!([]));
        let restart = s.take("restart");
        s.reply(old, json!({"breakpoints":[{"verified":true}]}));
        fail(&mut s, &restart);
        assert!(!s.state.restart_pending && !s.ended);
        assert_eq!(s.state.restart_count, 0);
        assert!(s.state.info.contains("not available"));
        assert_eq!(s.state.phase, Phase::Paused);
        assert_ne!(s.state.paused_at(), Some(at));
        s.take("threads");
        assert_eq!(
            s.take("setBreakpoints")["arguments"]["breakpoints"],
            json!([])
        );
        assert!(s.outbox.is_empty());
        s.control(Control::Restart);
        let retry = s.take("restart");
        s.event("exited", &json!({}));
        fail(&mut s, &retry);
        assert!(s.ended && !s.state.restart_pending);
    }

    #[test]
    fn native_restart_is_capability_gated_and_never_restarts_attach_or_shutdown() {
        let mut s = running();
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsRestartRequest":false}}),
        );
        s.control(Control::Restart);
        assert!(!s.state.supports_restart);
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsRestartRequest":true}}),
        );
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsRestartFrame":false}}),
        );
        assert!(s.state.supports_restart);
        s.state.attached = true;
        s.control(Control::Restart);
        s.state.attached = false;
        s.state.motion_pending = true;
        s.control(Control::Restart);
        s.state.motion_pending = false;
        assert!(s.outbox.is_empty());
        s.control(Control::Restart);
        let pending = s.take("restart");
        s.event("continued", &json!({}));
        s.control(Control::Restart);
        assert!(s.outbox.is_empty() && s.state.restart_pending);
        s.finish(Err("restart timed out".into()));
        s.reply(pending, json!({}));
        s.control(Control::Restart);
        assert_eq!(s.state.phase, Phase::Ended);
        assert!(!s.state.restart_pending && s.state.restart_count == 0 && s.outbox.is_empty());
    }

    #[test]
    fn restart_preserves_exception_choices_but_invalidates_process_addresses() {
        let mut s = running();
        s.event(
            "capabilities",
            &json!({"capabilities":{
                "supportsDataBreakpoints":true,
                "supportsInstructionBreakpoints":true,
                "exceptionBreakpointFilters":[{"filter":"caught","default":true}]
            }}),
        );
        s.answer("setInstructionBreakpoints", json!({}));
        s.answer("setExceptionBreakpoints", json!({}));
        assert!(s.state.exception_filters[0].verified);
        s.state.data_breakpoints.push(DataBreakpoint {
            token: 1,
            ..Default::default()
        });
        s.state.instruction_breakpoints.push(InstructionBreakpoint {
            token: 2,
            address: "0xff".into(),
            ..Default::default()
        });
        s.state.memory = Some(MemoryPage::default());
        s.state.disassembly = Some(DisassemblyPage::default());
        s.control(Control::Restart);
        for command in ["setDataBreakpoints", "setInstructionBreakpoints"] {
            assert_eq!(s.take(command)["arguments"]["breakpoints"], json!([]));
        }
        assert!(s.state.memory.is_none() && s.state.disassembly.is_none());
        assert!(s.state.data_breakpoints.is_empty() && s.state.instruction_breakpoints.is_empty());
        assert!(!s.state.exception_filters[0].verified);
        let restart = s.take("restart");
        s.event("initialized", &json!({}));
        s.reply(restart, json!({}));
        s.answer("setInstructionBreakpoints", json!({}));
        let exception = s.take("setExceptionBreakpoints");
        assert_eq!(exception["arguments"]["filters"], json!(["caught"]));
        s.reply(exception, json!({}));
        assert_eq!(s.state.phase, Phase::Starting);
        s.answer("configurationDone", json!({}));
        assert!(s.state.exception_filters[0].verified);
        assert_eq!(s.state.phase, Phase::Running);
    }
}
