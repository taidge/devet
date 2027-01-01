//! Targeted steps, reverse execution and frame restart share the resume handshake.
use super::*;

const TARGET_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_TARGETS: usize = 512;

fn step_targets(body: &Value) -> Result<Vec<StepTarget>, &'static str> {
    let targets = body["targets"]
        .as_array()
        .ok_or("Invalid stepInTargets response")?;
    // The client requests one-based positions. Zero means unavailable for
    // coordinates, but is a legitimate adapter target (or stack frame) ID.
    let position = |value: &Value| {
        let n = u32::try_from(value.as_u64()?).ok()?;
        (n > 0).then_some(n as usize)
    };
    let mut ids = std::collections::HashSet::new();
    let mut result = Vec::new();
    for item in targets.iter().take(MAX_TARGETS) {
        let Some(id) = item["id"].as_i64() else {
            continue;
        };
        let name = label(&item["label"]).replace(char::is_control, " ");
        if name.trim().is_empty() || !ids.insert(id) {
            continue;
        }
        result.push(StepTarget {
            id,
            label: name,
            line: position(&item["line"]),
            column: position(&item["column"]),
            end_line: position(&item["endLine"]),
            end_column: position(&item["endColumn"]),
        });
    }
    if result.is_empty() && !targets.is_empty() {
        return Err("Adapter returned invalid step-in targets");
    }
    Ok(result)
}

impl Session {
    pub(super) fn motion_capabilities(&mut self, caps: &Value) {
        // A capabilities event is a delta. Omitted fields retain their values.
        if let Some(enabled) = caps["supportsStepInTargetsRequest"].as_bool() {
            self.state.supports_step_targets = enabled;
            if !enabled {
                self.clear_step_targets();
            }
        }
        if let Some(enabled) = caps["supportsStepBack"].as_bool() {
            self.state.supports_step_back = enabled;
        }
        if let Some(enabled) = caps["supportsRestartFrame"].as_bool() {
            self.state.supports_restart_frame = enabled;
        }
        if let Some(enabled) = caps["supportsRestartRequest"].as_bool() {
            self.state.supports_restart = enabled;
        }
    }

    fn can_start_motion(&self, at: PausedAt) -> bool {
        !self.ended
            && self.state.paused_at() == Some(at)
            && !self.state.motion_pending
            && self.state.run_target.is_none()
    }

    pub(super) fn clear_step_targets(&mut self) {
        self.pending
            .retain(|_, p| !matches!(p, Pending::StepTargets { .. }));
        self.state.step_targets = None;
    }

    pub(super) fn request_step_targets(&mut self, at: PausedAt, token: u64) {
        if !self.can_start_motion(at) {
            return;
        }
        // Retire the old wire sequence *and* any previous authority to step.
        self.clear_step_targets();
        if !self.state.supports_step_targets {
            self.step_targets_reply(at, token, Err("Adapter does not support step-in targets"));
        } else if let Some(frame) = at.frame {
            self.request(
                "stepInTargets",
                json!({"frameId":frame}),
                Pending::StepTargets {
                    at,
                    token,
                    since: Instant::now(),
                },
            );
        } else {
            self.step_targets_reply(at, token, Err("Select a stack frame for step-in targets"));
        }
    }

    pub(super) fn step_targets_reply(
        &mut self,
        at: PausedAt,
        token: u64,
        body: Result<&Value, &str>,
    ) {
        if !self.can_start_motion(at) {
            return;
        }
        let result = match body {
            Ok(body) => step_targets(body),
            Err(reason) => Err(reason),
        };
        let (items, error) = match result {
            Ok(items) => (items, None),
            Err(reason) => (
                Vec::new(),
                Some(
                    reason
                        .chars()
                        .take(512)
                        .collect::<String>()
                        .replace(char::is_control, " "),
                ),
            ),
        };
        self.state.step_targets = Some(Arc::new(StepTargets {
            at,
            token,
            items,
            error,
        }));
    }

    pub(super) fn step_targets_tick(&mut self) -> bool {
        if self.state.phase != Phase::Paused || !self.state.supports_step_targets {
            return false;
        }
        let expired = self.pending.iter().find_map(|(seq, p)| match p {
            Pending::StepTargets { since, .. } if since.elapsed() >= TARGET_TIMEOUT => Some(*seq),
            _ => None,
        });
        if let Some(Pending::StepTargets { at, token, .. }) =
            expired.and_then(|seq| self.pending.remove(&seq))
        {
            self.step_targets_reply(at, token, Err("Step-in targets request timed out"));
            return true;
        }
        false
    }

    pub(super) fn motion(&mut self, at: PausedAt, kind: Motion) {
        if !self.can_start_motion(at) {
            return;
        }

        let (command, arguments) = match kind {
            Motion::StepIntoTarget { token, id } => {
                // A stale target must never fall back to an ordinary stepIn.
                if !self.state.supports_step_targets
                    || at.frame.is_none()
                    || !self.state.step_targets.as_ref().is_some_and(|targets| {
                        targets.at == at
                            && targets.token == token
                            && targets.error.is_none()
                            && targets.items.iter().any(|item| item.id == id)
                    })
                {
                    return;
                }
                ("stepIn", json!({"threadId":at.thread,"targetId":id}))
            }
            Motion::StepBack | Motion::ReverseContinue => {
                if !self.state.supports_step_back {
                    self.state.info = "Adapter does not support reverse execution".into();
                    return;
                }
                let command = match kind {
                    Motion::StepBack => "stepBack",
                    _ => "reverseContinue",
                };
                (command, json!({"threadId":at.thread}))
            }
            Motion::RestartFrame => {
                if !self.state.supports_restart_frame {
                    self.state.info = "Adapter does not support restartFrame".into();
                    return;
                }
                let Some(frame) = at.frame else {
                    self.state.info = "Select a stack frame to restart".into();
                    return;
                };
                if !self.state.can_restart_frame() {
                    self.state.info = "Selected frame cannot be restarted".into();
                    return;
                }
                ("restartFrame", json!({"frameId":frame}))
            }
        };
        // Keep the current stack and inspection handles until execution moves.
        // A rejected restart or exhausted reverse history leaves them valid.
        self.request(command, arguments, Pending::Resume);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn supported() -> Value {
        json!({"supportsStepBack":true,"supportsRestartFrame":true})
    }

    fn stop(s: &mut Session) {
        s.stopped(3);
        s.answer(
            "stackTrace",
            json!({"stackFrames":[
                {"id":7,"name":"top"},
                {"id":8,"name":"native","canRestart":false},
                {"id":0,"name":"main","canRestart":true}
            ]}),
        );
        s.answer(
            "scopes",
            json!({"scopes":[{"name":"Locals","variablesReference":20}]}),
        );
        s.answer(
            "variables",
            json!({"variables":[{"name":"x","value":"42","variablesReference":0}]}),
        );
    }

    fn paused(caps: Value) -> Session {
        let mut s = fixture();
        s.initialize();
        s.answer("initialize", caps);
        s.receive(json!({"type":"event","event":"initialized"}))
            .unwrap();
        s.answer("launch", json!({}));
        stop(&mut s);
        s
    }

    fn update(s: &mut Session, caps: Value) {
        s.receive(json!({"type":"event","event":"capabilities","body":{"capabilities":caps}}))
            .unwrap();
    }

    fn fail(s: &mut Session, packet: &Value) {
        s.receive(json!({"type":"response","command":packet["command"],
            "request_seq":packet["seq"],"success":false,"message":"cannot rewind"}))
            .unwrap();
    }

    fn targets(s: &mut Session, token: u64) -> Value {
        s.control(Control::StepTargets {
            at: s.state.paused_at().unwrap(),
            token,
        });
        s.take("stepInTargets")
    }

    fn select(at: PausedAt, token: u64, id: i64) -> Control {
        Control::Motion {
            at,
            kind: Motion::StepIntoTarget { token, id },
        }
    }

    #[test]
    fn selecting_target_zero_uses_the_selected_frame_and_the_resume_handshake() {
        let mut s = paused(json!({"supportsStepInTargetsRequest":true}));
        s.control(Control::Frame(0));
        s.answer("scopes", json!({"scopes":[]}));
        let at = s.state.paused_at().unwrap();
        let request = targets(&mut s, 41);
        assert_eq!(request["arguments"], json!({"frameId":0}));
        assert!(!s.state.motion_pending);
        s.reply(
            request,
            json!({"targets":[
                {"id":0,"label":"foo","line":12,"column":3,"endLine":12,"endColumn":8},
                {"id":17,"label":"foo","line":0,"column":-1},
                {"id":17,"label":"duplicate"},
                {"label":"bad"},
                {"id":"bad","label":"bad"}
            ]}),
        );
        let reply = s.state.step_targets.as_ref().unwrap();
        assert_eq!((reply.at, reply.token), (at, 41));
        assert_eq!(reply.items.len(), 2);
        assert_eq!(
            reply.items[0],
            StepTarget {
                id: 0,
                label: "foo".into(),
                line: Some(12),
                column: Some(3),
                end_line: Some(12),
                end_column: Some(8)
            }
        );
        assert_eq!(
            reply.items[1],
            StepTarget {
                id: 17,
                label: "foo".into(),
                ..Default::default()
            }
        );
        s.control(select(at, 40, 0));
        s.control(select(at, 41, 1));
        assert!(s.outbox.is_empty());
        s.control(select(at, 41, 0));
        let step = s.take("stepIn");
        assert_eq!(step["arguments"], json!({"threadId":3, "targetId":0}));
        assert!(s.state.motion_pending && s.state.step_targets.is_none());
        s.control(select(at, 41, 0));
        s.control(Control::StepTargets { at, token: 42 });
        assert!(s.outbox.is_empty());
        s.reply(step, json!({}));
        assert_eq!(s.state.phase, Phase::Running);
    }

    #[test]
    fn newer_lookup_revokes_old_selection_and_ignores_late_errors_and_successes() {
        let mut s = paused(json!({"supportsStepInTargetsRequest":true}));
        let at = s.state.paused_at().unwrap();
        let initial = targets(&mut s, 1);
        s.reply(initial, json!({"targets":[{"id":1,"label":"old"}]}));
        let first = targets(&mut s, 2);
        assert!(s.state.step_targets.is_none());
        s.control(select(at, 1, 1));
        let second = targets(&mut s, 3);
        let new = targets(&mut s, 4);
        s.reply(new, json!({"targets":[{"id":1,"label":"new"}]}));
        let before = s.state.clone();
        s.reply(first, json!({"targets":[]}));
        fail(&mut s, &second);
        s.control(select(at, 1, 1));
        assert_eq!(s.state, before);
        assert!(s.outbox.is_empty());
        s.control(select(at, 4, 1));
        let step = s.take("stepIn");
        fail(&mut s, &step);
        assert_eq!(s.state.paused_at(), Some(at));
        assert!(s.state.info.contains("cannot rewind"));
        s.control(select(at, 4, 1));
        assert!(s.outbox.is_empty());
        // Ordinary F11 still works after a rejected targeted step.
        s.control(Control::StepIn);
        assert!(s.take("stepIn")["arguments"].get("targetId").is_none());
    }

    #[test]
    fn target_capabilities_are_deltas_and_revocation_cancels_pending_or_ready_choices() {
        let mut s = paused(json!({}));
        let at = s.state.paused_at().unwrap();
        s.control(Control::StepTargets { at, token: 1 });
        assert!(s.outbox.is_empty());
        assert!(s.state.step_targets.as_ref().unwrap().error.is_some());
        update(&mut s, json!({"supportsStepInTargetsRequest":true}));
        let stale = targets(&mut s, 2);
        update(&mut s, json!({"supportsStepInTargetsRequest":false}));
        update(&mut s, json!({"supportsStepInTargetsRequest":true}));
        s.reply(stale, json!({"targets":[{"id":1,"label":"f"}]}));
        assert!(s.state.step_targets.is_none());
        let current = targets(&mut s, 3);
        update(&mut s, json!({"supportsStepBack":false}));
        s.reply(current, json!({"targets":[{"id":1,"label":"f"}]}));
        assert!(s.state.supports_step_targets && s.state.step_targets.is_some());
        update(&mut s, json!({"supportsStepInTargetsRequest":false}));
        s.control(select(at, 3, 1));
        assert!(s.state.step_targets.is_none() && s.outbox.is_empty());
    }

    #[test]
    fn a_target_never_survives_switching_frames_stops_or_execution() {
        let mut s = paused(json!({"supportsStepInTargetsRequest":true}));
        let original = s.state.paused_at().unwrap();
        let old = targets(&mut s, 1);
        for id in [8, 7] {
            s.control(Control::Frame(id));
            s.answer("scopes", json!({"scopes":[]}));
        }
        s.reply(old, json!({"targets":[{"id":1,"label":"f"}]}));
        assert!(s.state.step_targets.is_none());
        let old = targets(&mut s, 2);
        stop(&mut s);
        let at = s.state.paused_at().unwrap();
        assert_ne!(at.stop_id, original.stop_id);
        s.control(Control::StepTargets {
            at: original,
            token: 3,
        });
        s.reply(old, json!({"targets":[{"id":1,"label":"f"}]}));
        assert!(s.state.step_targets.is_none() && s.outbox.is_empty());
        let current = targets(&mut s, 4);
        s.reply(current, json!({"targets":[{"id":1,"label":"f"}]}));
        s.control(select(original, 4, 1));
        assert!(s.outbox.is_empty());
        s.control(Control::Thread(10));
        s.take("stackTrace");
        assert!(s.state.step_targets.is_none());
        let waiting = s.state.paused_at().unwrap();
        s.control(Control::StepTargets {
            at: waiting,
            token: 5,
        });
        assert!(s.state.step_targets.as_ref().unwrap().error.is_some());
        s.control(Control::Continue);
        s.take("continue");
        assert!(s.state.step_targets.is_none());
    }

    #[test]
    fn variables_only_refresh_keeps_targets_but_a_run_to_request_retires_them() {
        let mut s = paused(json!({"supportsStepInTargetsRequest":true}));
        let at = s.state.paused_at().unwrap();
        let request = targets(&mut s, 10);
        s.event("invalidated", &json!({"areas":["variables"]}));
        s.answer("scopes", json!({"scopes":[]}));
        s.reply(request, json!({"targets":[{"id":0,"label":"f"}]}));
        assert!(s.state.step_targets.is_some());
        s.control(Control::RunTo {
            at,
            target: RunTarget {
                path: s.launch.root.join("demo.rs"),
                line: 11,
                column: None,
            },
        });
        s.take("setBreakpoints");
        assert!(s.state.step_targets.is_none());
        s.control(Control::StepTargets { at, token: 11 });
        s.control(select(at, 10, 0));
        assert!(s.outbox.is_empty() && !s.state.motion_pending);
    }

    #[test]
    fn lookup_errors_empty_results_and_timeouts_are_distinct_and_retriable() {
        let mut s = paused(json!({"supportsStepInTargetsRequest":true}));
        let info = s.state.info.clone();
        let empty = targets(&mut s, 1);
        s.reply(empty, json!({"targets":[]}));
        let reply = s.state.step_targets.as_ref().unwrap();
        assert!(reply.error.is_none() && reply.items.is_empty());
        let bad = targets(&mut s, 2);
        s.reply(bad, json!({"targets":[{"id":1}]}));
        assert!(s.state.step_targets.as_ref().unwrap().error.is_some());
        let request = targets(&mut s, 3);
        fail(&mut s, &request);
        let error = s.state.step_targets.as_ref().unwrap();
        assert!(error.error.as_deref().unwrap().contains("cannot rewind"));
        let stalled = targets(&mut s, 4);
        for p in s.pending.values_mut() {
            if let Pending::StepTargets { since, .. } = p {
                *since -= TARGET_TIMEOUT;
            }
        }
        assert!(s.tick());
        s.reply(stalled, json!({"targets":[]}));
        let error = s.state.step_targets.as_ref().unwrap();
        assert!(error.error.as_deref().unwrap().contains("timed out"));
        assert_eq!(error.token, 4);
        assert!(s.state.console.is_empty());
        assert_eq!(s.state.info, info);
        assert!(!s.state.motion_pending);
    }

    #[test]
    fn motions_use_the_selected_context_and_share_one_resume_slot() {
        for (kind, command, arguments) in [
            (Motion::StepBack, "stepBack", json!({"threadId":3})),
            (
                Motion::ReverseContinue,
                "reverseContinue",
                json!({"threadId":3}),
            ),
            (Motion::RestartFrame, "restartFrame", json!({"frameId":7})),
        ] {
            let mut s = paused(supported());
            let at = s.state.paused_at().unwrap();
            s.control(Control::Motion { at, kind });
            let packet = s.take(command);
            assert_eq!(packet["arguments"], arguments);
            assert!(s.state.motion_pending);
            s.control(Control::Motion { at, kind });
            s.control(Control::Continue);
            s.control(Control::Frame(0));
            s.control(Control::Thread(10));
            assert_eq!(s.state.paused_at(), Some(at));
            assert!(s.outbox.is_empty());
            s.reply(packet, json!({}));
            assert_eq!(s.state.phase, Phase::Running);
            assert!(!s.state.motion_pending);
            assert!(s.state.frames.is_empty());
            s.control(Control::Motion { at, kind });
            assert!(s.outbox.is_empty());
        }
    }

    #[test]
    fn adapter_deltas_and_frame_override_are_checked_at_dispatch() {
        let mut s = paused(json!({}));
        let at = s.state.paused_at().unwrap();
        for kind in [
            Motion::RestartFrame,
            Motion::StepBack,
            Motion::ReverseContinue,
        ] {
            s.control(Control::Motion { at, kind });
        }
        assert!(s.outbox.is_empty());
        update(&mut s, supported());
        assert!(s.state.supports_step_back && s.state.can_restart_frame());
        update(&mut s, json!({"supportsStepBack":false}));
        assert!(!s.state.supports_step_back && s.state.can_restart_frame());
        for kind in [Motion::StepBack, Motion::ReverseContinue] {
            s.control(Control::Motion { at, kind });
        }
        assert!(s.outbox.is_empty());

        let kind = Motion::RestartFrame;
        s.control(Control::Frame(8));
        s.answer("scopes", json!({"scopes":[]}));
        assert!(!s.state.can_restart_frame());
        let at = s.state.paused_at().unwrap();
        s.control(Control::Motion { at, kind });
        assert!(s.outbox.is_empty());

        s.control(Control::Frame(0));
        s.answer("scopes", json!({"scopes":[]}));
        assert!(s.state.can_restart_frame());
        let at = s.state.paused_at().unwrap();
        update(
            &mut s,
            json!({"supportsRestartFrame":false, "supportsStepBack":"true"}),
        );
        s.control(Control::Motion { at, kind });
        assert!(!s.state.supports_step_back && s.outbox.is_empty());
        update(&mut s, json!({"supportsRestartFrame":true}));
        s.control(Control::Motion { at, kind });
        assert_eq!(s.take("restartFrame")["arguments"], json!({"frameId":0}));
    }

    #[test]
    fn stale_contexts_are_ignored_and_only_thread_motions_work_without_a_frame() {
        let mut s = paused(supported());
        let current = s.state.paused_at().unwrap();
        let before = s.state.clone();
        for at in [
            PausedAt {
                stop_id: current.stop_id - 1,
                ..current
            },
            PausedAt {
                frame: Some(0),
                ..current
            },
            PausedAt {
                thread: 10,
                ..current
            },
        ] {
            s.control(Control::Motion {
                at,
                kind: Motion::StepBack,
            });
        }
        assert_eq!(s.state, before);
        assert!(s.outbox.is_empty());
        s.control(Control::Thread(10));
        let stack = s.take("stackTrace");
        let at = s.state.paused_at().unwrap();
        assert_eq!(at.frame, None);
        s.control(Control::Motion {
            at,
            kind: Motion::RestartFrame,
        });
        s.control(Control::Motion {
            at,
            kind: Motion::ReverseContinue,
        });
        assert_eq!(
            s.take("reverseContinue")["arguments"],
            json!({"threadId":10})
        );
        s.receive(json!({"type":"event","event":"continued","body":{"threadId":10}}))
            .unwrap();
        s.reply(stack, json!({"stackFrames":[{"id":1,"name":"late"}]}));
        assert_eq!(s.state.phase, Phase::Running);
        assert!(!s.state.motion_pending && s.outbox.is_empty());
    }

    #[test]
    fn rejected_motion_preserves_the_pause_and_allows_retry() {
        let mut s = paused(supported());
        let at = s.state.paused_at().unwrap();
        let before = s.state.clone();
        let kind = Motion::RestartFrame;
        s.control(Control::Motion { at, kind });
        let request = s.take("restartFrame");
        fail(&mut s, &request);
        assert!(s.state.info.contains("cannot rewind"));
        assert_eq!(s.state.paused_at(), Some(at));
        assert_eq!(s.state.frames, before.frames);
        assert_eq!(s.state.variables, before.variables);
        assert!(!s.state.motion_pending);
        s.control(Control::Next);
        s.control(Control::Motion { at, kind });
        let next = s.take("next");
        assert!(s.outbox.is_empty());
        fail(&mut s, &next);
        s.control(Control::Motion { at, kind });
        s.answer("restartFrame", json!({}));
        assert_eq!(s.state.phase, Phase::Running);
    }

    #[test]
    fn run_to_cursor_and_reverse_execution_are_mutually_exclusive() {
        let mut s = paused(supported());
        let at = s.state.paused_at().unwrap();
        let kind = Motion::ReverseContinue;
        let target = RunTarget {
            path: s.launch.root.join("demo.rs"),
            line: 11,
            column: None,
        };
        s.control(Control::Motion { at, kind });
        s.control(Control::RunTo {
            at,
            target: target.clone(),
        });
        let request = s.take("reverseContinue");
        assert!(s.state.run_target.is_none() && s.outbox.is_empty());
        fail(&mut s, &request);
        s.control(Control::RunTo { at, target });
        s.take("setBreakpoints");
        s.control(Control::Motion { at, kind });
        assert!(s.state.run_target.is_some());
        assert!(!s.state.motion_pending && s.outbox.is_empty());
    }

    #[test]
    fn terminated_event_blocks_queued_motion_before_disconnect() {
        let mut s = paused(supported());
        let at = s.state.paused_at().unwrap();
        s.receive(json!({"type":"event","event":"terminated"}))
            .unwrap();
        let ended = s.state.clone();
        s.control(Control::Motion {
            at,
            kind: Motion::StepBack,
        });
        assert_eq!(s.state, ended);
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn new_stop_invalidates_old_motion_even_if_the_adapter_reuses_frame_ids() {
        for rejected in [false, true] {
            let mut s = paused(supported());
            let at = s.state.paused_at().unwrap();
            let kind = Motion::StepBack;
            s.control(Control::Motion { at, kind });
            let earlier = s.take("stepBack");
            stop(&mut s);
            assert!(!s.state.motion_pending);
            assert_ne!(at.stop_id, s.state.stop_id);
            s.control(Control::Motion { at, kind });
            assert!(s.outbox.is_empty());
            let at = s.state.paused_at().unwrap();
            s.control(Control::Motion { at, kind });
            let current = s.take("stepBack");
            let before = s.state.clone();
            if rejected {
                fail(&mut s, &earlier);
            } else {
                s.reply(earlier, json!({}));
            }
            assert_eq!(s.state, before);
            s.reply(current, json!({}));
            assert_eq!(s.state.phase, Phase::Running);
        }
    }
}
