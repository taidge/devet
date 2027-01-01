//! Value writes address a single paused frame. Never derive an expression
//! or variable identifier from the shortened text painted in the sidebar.
use super::*;

const WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_EXPANDED: usize = 64;
const MAX_DEPTH: usize = 16;

pub(super) fn valid_name(name: &str) -> bool {
    !name.trim().is_empty() && name.len() <= 65536 && !name.contains('\0')
}

pub(super) fn identifier(value: &Value) -> Option<String> {
    value.as_str().filter(|s| valid_name(s)).map(str::to_owned)
}

pub(super) fn read_only(body: &Value) -> bool {
    let hint = &body["presentationHint"];
    hint["lazy"] == true || items(hint, "attributes").iter().any(|v| v == "readOnly")
}

// Rebuild expansions using the name and occurrence among siblings. No
// variable references or UI targets can survive the write.
#[derive(Default)]
pub(super) struct Plan {
    children: HashMap<(String, usize), Plan>,
    pub(super) loaded: usize,
}

impl Session {
    pub(super) fn value_capabilities(&mut self, caps: &Value) {
        if let Some(enabled) = caps["supportsSetVariable"].as_bool() {
            self.state.supports_set_variable = enabled;
        }
        if let Some(enabled) = caps["supportsSetExpression"].as_bool() {
            self.state.supports_set_expression = enabled;
        }
    }

    fn visible_target(&self, target: &ValueTarget) -> bool {
        match target {
            ValueTarget::Variable(id) => {
                *id != 0 && self.state.variables.iter().any(|row| row.target == *id)
            }
            ValueTarget::WatchChild { version, key } => {
                self.state.watch_child(*version, *key).is_some()
            }
            ValueTarget::Watch {
                version,
                id,
                expression,
            } => {
                self.state.watch_version == *version
                    && self
                        .state
                        .watches
                        .iter()
                        .any(|row| row.id == *id && row.expression == *expression)
            }
        }
    }

    pub(super) fn clear_value_write(&mut self) {
        self.state.value_write = None;
        self.pending.retain(|_, p| !matches!(p, Pending::Write(_)));
    }

    pub(super) fn prune_value_write(&mut self) {
        if self.state.value_write.as_ref().is_some_and(|write| {
            !matches!(write.result, Some(Ok(()))) && !self.visible_target(&write.target)
        }) {
            self.clear_value_write();
        }
    }

    fn write_args(
        &self,
        target: &ValueTarget,
        frame: i64,
        value: &str,
    ) -> Option<(&'static str, Value)> {
        let expression = match target {
            ValueTarget::Variable(target) => {
                let index = self
                    .state
                    .variables
                    .iter()
                    .position(|v| v.target == *target)?;
                let handle = self.handles.get(index)?;
                if self.state.supports_set_variable
                    && handle.parent > 0
                    && let Some(name) = handle.name.as_deref()
                {
                    return Some((
                        "setVariable",
                        json!({
                            "name":name,"value":value,"variablesReference":handle.parent
                        }),
                    ));
                }
                self.state.variables[index].tree.expression.as_deref()?
            }
            ValueTarget::Watch { expression, .. } => expression.as_str(),
            ValueTarget::WatchChild { version, key } => {
                // A visible label may be a synthetic group, alias or truncated
                // name. Only the adapter can identify a writable expression.
                self.state.watch_child(*version, *key)?.evaluate_name()?
            }
        };
        (self.state.supports_set_expression && valid_name(expression)).then(|| {
            (
                "setExpression",
                json!({"expression":expression,"value":value,"frameId":frame}),
            )
        })
    }

    pub(super) fn set_value(
        &mut self,
        at: PausedAt,
        token: u64,
        target: ValueTarget,
        value: String,
    ) {
        let Some(frame) = at.frame else { return };
        if self.ended
            || self.state.paused_at() != Some(at)
            || self.state.value_pending()
            || self
                .state
                .value_write
                .as_ref()
                .is_some_and(|w| w.token == token)
            || !self.visible_target(&target)
        {
            return;
        }
        let args = if value.trim().is_empty() || value.len() > 4096 || value.contains('\0') {
            Err("Enter a non-empty value of up to 4096 bytes without NUL characters")
        } else if !self.state.can_set_value(&target) || self.cursor_waiting() {
            Err("This value cannot be changed in the current frame")
        } else {
            self.write_args(&target, frame, &value)
                .ok_or("Missing writable variable or expression")
        };
        let result = match args {
            Ok((command, args)) => {
                self.request(command, args, Pending::Write(Instant::now()));
                None
            }
            Err(message) => Some(Err(message.to_owned())),
        };
        self.state.value_write = Some(ValueWrite {
            at,
            token,
            target,
            result,
        });
    }

    pub(super) fn value_tick(&mut self) -> bool {
        if !self.state.value_pending() {
            return false;
        }
        let Some((seq, start)) = self.pending.iter().find_map(|(&seq, p)| match p {
            Pending::Write(start) if start.elapsed() >= WRITE_TIMEOUT => Some((seq, *start)),
            _ => None,
        }) else {
            return false;
        };
        self.pending.remove(&seq);
        self.value_reply(start, Ok(()));
        true
    }

    pub(super) fn value_reply(&mut self, start: Instant, result: Result<(), String>) {
        let Some(write) = self.state.value_write.as_ref() else {
            return;
        };
        if self.state.paused_at() != Some(write.at)
            || !self.visible_target(&write.target)
            || self.state.motion_pending
            || self.ended
        {
            self.clear_value_write();
            return;
        }
        let result = if start.elapsed() >= WRITE_TIMEOUT {
            Err("Value update timed out. The adapter may still have applied it.".into())
        } else {
            result
        };
        let frame = write.at.frame;
        let success = result.is_ok();
        if let Some(write) = self.state.value_write.as_mut() {
            write.result = Some(result.map_err(|e| e.chars().take(2048).collect()));
        }
        if success && let Some(frame) = frame {
            self.refresh_values(frame);
        }
    }

    pub(super) fn refresh_values(&mut self, frame: i64) {
        let plan = (!self.state.variables.is_empty())
            .then(|| {
                let mut next = 0;
                let mut remaining = MAX_EXPANDED;
                self.expansion_plan(&mut next, 0, &mut remaining)
            })
            .or_else(|| self.restore_scopes.take());
        let write = self.state.value_write.take();
        self.scopes(frame);
        self.state.value_write = write;
        self.restore_scopes = plan;
    }

    fn expansion_plan(&self, next: &mut usize, depth: usize, remaining: &mut usize) -> Plan {
        let mut plan = Plan::default();
        let mut counts = HashMap::new();
        while *remaining > 0 && *next < self.state.variables.len() {
            let i = *next;
            let row = &self.state.variables[i];
            if row.depth < depth {
                break;
            }
            *next += 1;
            if row.depth > depth {
                continue;
            }
            let Some(name) = self.handles[i].name.as_deref() else {
                continue;
            };
            let nth = counts.entry(name).or_insert(0usize);
            *nth += 1;
            if row.expanded && depth < MAX_DEPTH {
                *remaining -= 1;
                let mut children = self.expansion_plan(next, depth + 1, remaining);
                children.loaded = row.tree.loaded;
                plan.children.insert((name.to_owned(), *nth), children);
            }
        }
        plan
    }

    pub(super) fn reopen(&mut self, first: usize, start: usize, count: usize, plan: &mut Plan) {
        if plan.children.is_empty() || count == 0 {
            return;
        }
        let mut counts = HashMap::new();
        let depth = self.state.variables[start].depth;
        for i in first..start + count {
            if self.state.variables[i].depth != depth {
                continue;
            }
            let Some(name) = self.handles[i].name.clone() else {
                continue;
            };
            let nth = counts.entry(name.clone()).or_insert(0usize);
            *nth += 1;
            if i >= start
                && let Some(children) = plan.children.remove(&(name, *nth))
            {
                self.handles[i].restore = children;
                self.load_variable(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn paused(variables: Value) -> Session {
        let mut s = fixture();
        s.initialize();
        s.answer(
            "initialize",
            json!({"supportsSetVariable":true,"supportsSetExpression":true}),
        );
        s.answer("launch", json!({}));
        s.event("initialized", &json!({}));
        s.stopped(3);
        s.answer(
            "stackTrace",
            json!({"stackFrames":[
                {"id":8,"name":"foo","source":{"name":"generated.rs"}},{"id":9,"name":"bar"}
            ]}),
        );
        assert_eq!(s.state.frames[0].source_name, "generated.rs");
        s.answer(
            "scopes",
            json!({"scopes":[{"name":"Locals","variablesReference":44}]}),
        );
        s.answer("variables", json!({"variables":variables}));
        s
    }

    fn set(s: &mut Session, token: u64, target: &ValueTarget, value: &str) {
        s.control(Control::SetValue {
            at: s.state.paused_at().unwrap(),
            token,
            target: target.clone(),
            value: value.into(),
        });
    }

    fn result(s: &Session) -> &Result<(), String> {
        s.state
            .value_write
            .as_ref()
            .unwrap()
            .result
            .as_ref()
            .unwrap()
    }

    #[test]
    fn writes_full_name_in_nested_parent_and_reopens_with_new_handles() {
        let name = "字段".repeat(800);
        let mut s = paused(json!([{"name":"obj","variablesReference":45}]));
        s.toggle_variable(1);
        s.answer(
            "variables",
            json!({"variables":[{"name":name,"evaluateName":"obj.field","value":"1"}]}),
        );
        let row = &s.state.variables[2];
        assert!(row.has_parent && row.has_evaluate_name && row.name != name);
        let target = ValueTarget::Variable(row.target);
        s.control(Control::Watches {
            version: 1,
            expressions: vec!["obj.field".into()],
        });
        s.answer("evaluate", json!({"result":"1"}));
        set(&mut s, 1, &target, "2");
        let req = s.take("setVariable");
        assert_eq!(
            req["arguments"],
            json!({"name":name,"variablesReference":45,"value":"2"})
        );
        set(&mut s, 2, &target, "ignored");
        s.event("invalidated", &json!({"areas":["variables"]}));
        assert!(s.state.value_pending() && s.outbox.is_empty());
        s.reply(req, json!({"value":"2"}));
        assert!(result(&s).is_ok() && !s.state.can_set_value(&target));
        let scopes = s.take("scopes");
        s.answer("evaluate", json!({"result":"2"}));
        s.reply(
            scopes,
            json!({"scopes":[{"name":"Locals","variablesReference":144}]}),
        );
        s.answer(
            "variables",
            json!({"variables":[{"name":"obj","variablesReference":145}]}),
        );
        let child = s.take("variables");
        assert_eq!(child["arguments"]["variablesReference"], 145);
        s.reply(child, json!({"variables":[{"name":name,"value":"2"}]}));
        assert_eq!(s.state.variables[2].value, "2");
        assert_eq!(s.state.watches[0].value.as_deref(), Some("2"));
        assert_ne!(target, ValueTarget::Variable(s.state.variables[2].target));
        assert!(result(&s).is_ok());
    }

    #[test]
    fn expression_fallback_requires_valid_adapter_name_and_writeable_hint() {
        let expression = "item.member".repeat(180);
        let mut s = paused(json!([
            {"name":"display","evaluateName":expression},
            {"name":"plain"},
            {"name":"constant","evaluateName":"a","presentationHint":{"attributes":["readOnly"]}},
            {"name":"deferred","evaluateName":"b","presentationHint":{"lazy":true}},
            {"name":"bad\0name","evaluateName":"bad\0expr"}
        ]));
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsSetVariable":false}}),
        );
        for i in 2..=5 {
            let t = ValueTarget::Variable(s.state.variables[i].target);
            assert!(!s.state.can_set_value(&t));
            set(&mut s, i as u64, &t, "10");
        }
        assert!(s.outbox.is_empty());
        assert!(!s.state.variables[5].has_parent && !s.state.variables[5].has_evaluate_name);
        let target = ValueTarget::Variable(s.state.variables[1].target);
        assert!(s.state.can_set_value(&target));
        set(&mut s, 9, &target, "11");
        let req = s.take("setExpression");
        assert_eq!(
            req["arguments"],
            json!({"expression":expression,"frameId":8,"value":"11"})
        );
    }

    #[test]
    fn rejected_or_timed_out_write_preserves_original_and_allows_retry() {
        let mut s = paused(json!([{"name":"x","value":"1","evaluateName":"x"}]));
        let target = ValueTarget::Variable(s.state.variables[1].target);
        for (i, input) in ["".into(), "  ".into(), "a\0b".into(), "值".repeat(1366)]
            .iter()
            .enumerate()
        {
            set(&mut s, 10 + i as u64, &target, input);
            assert!(result(&s).is_err() && s.outbox.is_empty());
        }
        set(&mut s, 1, &target, "invalid");
        let first = s.take("setVariable");
        s.receive(
            json!({"type":"response","request_seq":first["seq"],"command":"setVariable",
            "success":false,"message":"expected integer"}),
        )
        .unwrap();
        assert!(
            result(&s)
                .as_ref()
                .unwrap_err()
                .contains("expected integer")
        );
        assert_eq!(s.state.variables[1].value, "1");
        assert!(s.state.can_set_value(&target) && s.outbox.is_empty());
        set(&mut s, 2, &target, "2");
        let late = s.take("setVariable");
        for p in s.pending.values_mut() {
            if let Pending::Write(start) = p {
                *start -= WRITE_TIMEOUT;
            }
        }
        assert!(s.value_tick() && result(&s).is_err());
        set(&mut s, 3, &target, "3");
        s.reply(late, json!({"value":"2"}));
        assert!(s.state.value_pending());
        s.answer("setVariable", json!({"value":"3"}));
        assert!(result(&s).is_ok());
        s.take("scopes");
    }

    #[test]
    fn watch_version_and_frame_bind_real_expression_writes() {
        let mut s = paused(json!([]));
        let targets = vec!["obj.a".to_owned(), "const".to_owned()];
        s.control(Control::Watches {
            version: 3,
            expressions: targets.clone(),
        });
        s.answer("evaluate", json!({"result":"1"}));
        s.answer(
            "evaluate",
            json!({"result":"2","presentationHint":{"attributes":["readOnly"]}}),
        );
        let target = ValueTarget::Watch {
            version: 3,
            id: s.state.watches[0].id.clone(),
            expression: "obj.a".into(),
        };
        assert!(!s.state.can_set_value(&ValueTarget::Watch {
            version: 3,
            id: s.state.watches[1].id.clone(),
            expression: "const".into()
        }));
        set(&mut s, 1, &target, "22");
        let req = s.take("setExpression");
        assert_eq!(
            req["arguments"],
            json!({"expression":"obj.a","value":"22","frameId":8})
        );
        s.control(Control::Watches {
            version: 4,
            expressions: targets,
        });
        s.reply(req, json!({"value":"22"}));
        set(&mut s, 2, &target, "23");
        assert!(s.state.value_write.is_none() && s.outbox.is_empty());
        let current = ValueTarget::Watch {
            version: 4,
            id: s.state.watches[0].id.clone(),
            expression: "obj.a".into(),
        };
        set(&mut s, 3, &current, "24");
        s.answer("setExpression", json!({"value":"24"}));
        assert!(result(&s).is_ok());
        s.take("scopes");
        let fresh = s.take("evaluate");
        assert_eq!(fresh["arguments"]["expression"], "obj.a");
        s.reply(fresh, json!({"result":"24"}));
        assert_eq!(s.state.watches[0].value.as_deref(), Some("24"));
    }

    #[test]
    fn stale_frame_and_continuation_drop_late_replies() {
        for change in [Control::Frame(9), Control::Continue] {
            let mut s = paused(json!([{"name":"x","value":"1"}]));
            let target = ValueTarget::Variable(s.state.variables[1].target);
            let mut at = s.state.paused_at().unwrap();
            at.stop_id += 1;
            s.control(Control::SetValue {
                at,
                token: 1,
                target: target.clone(),
                value: "3".into(),
            });
            assert!(s.outbox.is_empty());
            set(&mut s, 2, &target, "4");
            let req = s.take("setVariable");
            s.control(change.clone());
            s.take(if matches!(change, Control::Continue) {
                "continue"
            } else {
                "scopes"
            });
            s.reply(req, json!({"value":"4"}));
            assert!(s.state.value_write.is_none() && s.outbox.is_empty());
        }
    }
}
