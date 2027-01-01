//! A copy request uses only the adapter's expression for this exact row.
//! Never submit a display value as executable input.
use super::*;

const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Read {
    watch_version: Option<u64>,
    at: PausedAt,
    key: u64,
    token: u64,
    since: Instant,
}

impl Session {
    pub(super) fn clipboard_capabilities(&mut self, body: &Value) {
        if let Some(enabled) = body["supportsClipboardContext"].as_bool() {
            self.state.supports_clipboard = enabled;
        }
    }

    pub(super) fn clear_clipboard_request(&mut self) {
        self.pending
            .retain(|_, p| !matches!(p, Pending::CopyValue(_)));
        self.state.copied_value = None;
    }

    // Watch list edits renew all visible watch keys. An unrelated Variables
    // copy remains valid while a watch is moved, removed or renamed.
    pub(super) fn clear_watch_clipboard(&mut self) {
        self.pending
            .retain(|_, p| !matches!(p, Pending::CopyValue(read) if read.watch_version.is_some()));
        if self
            .state
            .copied_value
            .as_ref()
            .is_some_and(|v| v.watch_version.is_some())
        {
            self.state.copied_value = None;
        }
    }

    pub(super) fn copy_variable(&mut self, at: PausedAt, key: u64, token: u64) {
        self.copy_row(at, None, key, token);
    }

    pub(super) fn copy_watch(&mut self, at: PausedAt, version: u64, key: u64, token: u64) {
        self.copy_row(at, Some(version), key, token);
    }

    fn copy_row(&mut self, at: PausedAt, watch_version: Option<u64>, key: u64, token: u64) {
        self.clear_clipboard_request();
        let Some(input) = self.state.copy_input(at, watch_version, key) else {
            return;
        };
        if self.ended {
            return;
        }
        let request = Read {
            watch_version,
            at,
            key,
            token,
            since: Instant::now(),
        };
        if let Some(expr) = input.expression {
            let context = if self.state.supports_clipboard {
                "clipboard"
            } else if watch_version.is_some() {
                "watch"
            } else {
                "variables"
            };
            let arguments = json!({"context":context, "frameId":at.frame, "expression":expr});
            self.request("evaluate", arguments, Pending::CopyValue(request));
        } else {
            self.copied(request, None);
        }
    }

    pub(super) fn copied(&mut self, read: Read, result: Option<&str>) {
        let Some(input) = self.state.copy_input(read.at, read.watch_version, read.key) else {
            return;
        };
        let text = result
            .filter(|s| {
                read.since.elapsed() < TIMEOUT && s.len() <= 1024 * 1024 && !s.contains('\0')
            })
            .or_else(|| input.original.filter(|s| !s.contains('\0')))
            .map(str::to_owned);
        self.state.copied_value = Some(Arc::new(CopiedValue {
            watch_version: read.watch_version,
            at: read.at,
            key: read.key,
            token: read.token,
            text,
        }));
    }

    pub(super) fn clipboard_tick(&mut self) -> bool {
        let expired = self.pending.iter().find_map(|(id, p)| match p {
            Pending::CopyValue(read) if read.since.elapsed() >= TIMEOUT => Some(*id),
            _ => None,
        });
        if let Some(seq) = expired
            && let Some(Pending::CopyValue(read)) = self.pending.remove(&seq)
        {
            self.copied(read, None);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn paused() -> Session {
        let mut s = fixture();
        s.stopped(3);
        s.answer(
            "stackTrace",
            json!({"stackFrames":[{"id":10,"name":"main"}]}),
        );
        s.answer(
            "scopes",
            json!({"scopes":[{"name":"Locals","variablesReference":1}]}),
        );
        s.answer("variables",json!({"variables":[
            {"name":"field","evaluateName":"obj.field","value":"original"},
            {"name":"no-expression","value":"do_not_call()"},
            {"name":"unknown","value":"…","evaluateName":"obj.unknown","variablesReference":88,"presentationHint":{"lazy":true}}
        ]}));
        s
    }

    fn copy(s: &mut Session, row: usize, token: u64) {
        s.control(Control::CopyVariable {
            at: s.state.paused_at().unwrap(),
            key: s.state.variables[row].tree.key,
            token,
        });
    }

    fn copy_watch(s: &mut Session, key: u64, token: u64) {
        s.control(Control::CopyWatch {
            at: s.state.paused_at().unwrap(),
            version: s.state.watch_version,
            key,
            token,
        });
    }

    #[test]
    fn watch_clips_use_adapter_paths_and_ignore_replaced_row_or_list() {
        let mut s = paused();
        s.control(Control::Watches {
            version: 4,
            expressions: vec!["record".into()],
        });
        s.answer(
            "evaluate",
            json!({"result":"Record","variablesReference":20}),
        );
        let node = s.state.watches[0].node.clone();
        copy_watch(&mut s, node.key, 1);
        let req = s.take("evaluate");
        assert_eq!(
            req["arguments"],
            json!({"context":"watch","expression":"record","frameId":10})
        );
        s.reply(req, json!({"result":"root copy"}));
        assert_eq!(
            s.state.copied_value.as_ref().unwrap().text.as_deref(),
            Some("root copy")
        );
        s.control(Control::WatchTree {
            at: s.state.paused_at().unwrap(),
            version: 4,
            target: node.target,
            key: node.key,
            action: VariableAction::Toggle,
        });
        let long = "完整".repeat(650);
        s.answer("variables",json!({"variables":[
            {"name":"field","value":"do_not_evaluate()","evaluateName":"table[3].right"},
            {"name":"field","value":long},
            {"name":"field","value":"…","variablesReference":21,"presentationHint":{"lazy":true}}
        ]}));
        let rows = s.state.watches[0].children.clone();
        copy_watch(&mut s, rows[1].node.key, 2);
        assert!(s.outbox.is_empty());
        assert_eq!(
            s.state.copied_value.as_ref().unwrap().text.as_deref(),
            Some(long.as_str())
        );
        copy_watch(&mut s, rows[2].node.key, 3);
        assert!(s.outbox.is_empty() && s.state.copied_value.is_none());
        copy_watch(&mut s, rows[0].node.key, 4);
        let old = s.take("evaluate");
        assert_eq!(
            old["arguments"],
            json!({"context":"watch","frameId":10,"expression":"table[3].right"})
        );
        s.control(Control::Watches {
            version: 5,
            expressions: vec!["record".into()],
        });
        s.reply(old, json!({"result":"stale list"}));
        assert!(s.state.copied_value.is_none());
        copy_watch(&mut s, rows[0].node.key, 5);
        assert!(s.outbox.is_empty() && s.state.copied_value.is_none());
        let current = s.state.watches[0].children[0].node.key;
        assert_ne!(current, rows[0].node.key);
        copy_watch(&mut s, current, 6);
        let old = s.take("evaluate");
        assert_eq!(old["arguments"]["expression"], "table[3].right");
        let node = s.state.watches[0].node.clone();
        s.control(Control::WatchTree {
            at: s.state.paused_at().unwrap(),
            version: 5,
            target: node.target,
            key: node.key,
            action: VariableAction::Toggle,
        });
        s.reply(old, json!({"result":"stale node"}));
        assert!(s.state.copied_value.is_none());
    }

    #[test]
    fn copying_evaluates_the_advertised_path_and_only_accepts_the_latest_request() {
        let mut s = paused();
        copy(&mut s, 1, 1);
        let old = s.take("evaluate");
        assert_eq!(
            old["arguments"],
            json!({"expression":"obj.field","frameId":10,"context":"variables"})
        );
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsClipboardContext":true}}),
        );
        copy(&mut s, 1, 2);
        let new = s.take("evaluate");
        assert_eq!(new["arguments"]["context"], "clipboard");
        s.reply(old, json!({"result":"stale"}));
        assert!(s.state.copied_value.is_none());
        s.reply(new, json!({"result":"long\nrendering"}));
        assert_eq!(
            s.state.copied_value.as_ref().unwrap().text.as_deref(),
            Some("long\nrendering")
        );
        copy(&mut s, 1, 3);
        let late = s.take("evaluate");
        s.event("continued", &json!({}));
        s.reply(late, json!({"result":"old frame"}));
        assert!(s.state.copied_value.is_none());
    }

    #[test]
    fn copy_falls_back_without_evaluating_display_values_or_lazy_rows() {
        let mut s = paused();
        copy(&mut s, 2, 1);
        assert!(s.outbox.is_empty());
        assert_eq!(
            s.state.copied_value.as_ref().unwrap().text.as_deref(),
            Some("do_not_call()")
        );
        copy(&mut s, 3, 2);
        assert!(s.state.copied_value.is_none() && s.outbox.is_empty());
        copy(&mut s, 1, 3);
        let req = s.take("evaluate");
        s.receive(json!({"type":"response","request_seq":req["seq"],"command":"evaluate","success":false,"message":"unavailable"})).unwrap();
        assert_eq!(
            s.state.copied_value.as_ref().unwrap().text.as_deref(),
            Some("original")
        );
        copy(&mut s, 1, 4);
        let late = s.take("evaluate");
        for request in s.pending.values_mut() {
            if let Pending::CopyValue(read) = request {
                read.since -= TIMEOUT;
            }
        }
        assert!(s.tick());
        s.reply(late, json!({"result":"late"}));
        assert_eq!(
            s.state.copied_value.as_ref().unwrap().text.as_deref(),
            Some("original")
        );
    }
}
