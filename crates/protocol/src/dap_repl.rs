//! Read-only suggestions for the debug console. The worker owns at most one
//! lookup; replacing it retires its wire sequence, including late failures.
use super::*;

const MAX_TEXT: usize = 4096;
const MAX_TARGETS: usize = 512;
const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Lookup {
    token: u64,
    at: PausedAt,
    since: Instant,
}

fn single_line(text: &str) -> bool {
    text.len() <= MAX_TEXT && !text.contains(['\r', '\n', '\0'])
}

fn valid_column(text: &str, column: usize) -> bool {
    let mut offset = 0;
    for ch in text.chars() {
        if offset >= column {
            break;
        }
        offset += ch.len_utf16();
    }
    offset == column
}

fn target(value: &Value) -> Option<ReplItem> {
    let name = value["label"].as_str()?;
    if !single_line(name) || name.trim().is_empty() {
        return None;
    }
    let text = match &value["text"] {
        Value::Null => None,
        Value::String(s) if single_line(s) => Some(s.clone()),
        _ => return None,
    };
    // A malformed offset must never turn into a missing offset, which would
    // insert at the caret instead. Lengths are independent of the column base.
    let number = |key: &str, base: u32| -> Option<Option<usize>> {
        if value[key].is_null() {
            return Some(None);
        }
        let n = u32::try_from(value[key].as_u64()?).ok()?;
        Some(Some(n.checked_sub(base)? as usize))
    };
    Some(ReplItem {
        label: name.to_owned(),
        text,
        detail: label(&value["detail"]).replace(['\r', '\n', '\0'], " "),
        sort_text: label(&value["sortText"]),
        // initialize sets columnsStartAt1. selectionStart, unlike start, is
        // an offset within the inserted string and always starts at zero.
        start: number("start", 1)?,
        length: number("length", 0)?,
        selection_start: number("selectionStart", 0)?,
        selection_length: number("selectionLength", 0)?,
    })
}

impl Session {
    pub(super) fn repl_capabilities(&mut self, caps: &Value) {
        let enabled = caps["supportsCompletionsRequest"].as_bool();
        let chars = caps["completionTriggerCharacters"].as_array();
        if enabled.is_none() && chars.is_none() {
            return;
        }
        // Capabilities events contain partial updates. Preserve an explicit
        // empty list across disable/enable rather than defaulting it to '.'.
        if let Some(chars) = chars {
            let mut triggers = Vec::new();
            for s in chars.iter().take(128).filter_map(Value::as_str) {
                if (1..=16).contains(&s.len())
                    && !s.chars().any(char::is_control)
                    && !triggers.iter().any(|t| t == s)
                {
                    triggers.push(s.to_owned());
                }
            }
            self.repl_triggers = Some(triggers);
        }
        if let Some(enabled) = enabled {
            self.state.supports_completions = enabled;
        }
        if self.state.supports_completions {
            self.state.completion_triggers = self
                .repl_triggers
                .clone()
                .unwrap_or_else(|| vec![".".into()]);
        } else {
            self.clear_repl();
            self.state.completion_triggers.clear();
        }
    }

    pub(super) fn clear_repl(&mut self) {
        self.pending.retain(|_, p| !matches!(p, Pending::Repl(_)));
        self.state.completions = None;
    }

    fn repl_frame(&self, at: PausedAt) -> bool {
        !self.ended
            && !self.state.motion_pending
            && at.frame.is_some()
            && self.state.paused_at() == Some(at)
    }

    pub(super) fn repl_complete(&mut self, at: PausedAt, token: u64, text: String, column: usize) {
        if !self.repl_frame(at) {
            return;
        }
        self.clear_repl();
        let lookup = Lookup {
            token,
            at,
            since: Instant::now(),
        };
        if !self.state.supports_completions {
            self.repl_reply(lookup, Err("Adapter does not support completions"));
        } else if !single_line(&text) || !valid_column(&text, column) {
            self.repl_reply(lookup, Err("Invalid console input or UTF-16 column"));
        } else {
            self.request(
                "completions",
                json!({"frameId":at.frame, "text":text, "column":column + 1, "line":1}),
                Pending::Repl(lookup),
            );
        }
    }

    pub(super) fn repl_tick(&mut self) -> bool {
        if self.state.phase != Phase::Paused || !self.state.supports_completions {
            return false;
        }
        let seq = self.pending.iter().find_map(|(seq, p)| match p {
            Pending::Repl(q) if q.since.elapsed() >= TIMEOUT => Some(*seq),
            _ => None,
        });
        if let Some(Pending::Repl(q)) = seq.and_then(|seq| self.pending.remove(&seq)) {
            self.repl_reply(q, Err("Console completion timed out"));
            return true;
        }
        false
    }

    pub(super) fn repl_reply(&mut self, lookup: Lookup, result: Result<&Value, &str>) {
        if !self.repl_frame(lookup.at) {
            return;
        }
        let mut reply = ReplReply {
            token: lookup.token,
            at: lookup.at,
            items: vec![],
            error: None,
        };
        match result.and_then(|body| {
            body["targets"]
                .as_array()
                .ok_or("Invalid completion response")
        }) {
            Ok(items) => {
                reply.items = items.iter().take(MAX_TARGETS).filter_map(target).collect();
            }
            Err(message) => {
                reply.error = Some(
                    message
                        .chars()
                        .take(512)
                        .collect::<String>()
                        .replace(['\r', '\n', '\0'], " "),
                );
            }
        }
        self.state.completions = Some(Arc::new(reply));
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn paused(caps: Value) -> Session {
        let mut s = fixture();
        s.initialize();
        let init = s.take("initialize");
        assert_eq!(init["arguments"]["columnsStartAt1"], true);
        s.reply(init, caps);
        s.answer("launch", json!({}));
        s.stopped(3);
        s.answer("stackTrace", json!({"stackFrames":[{"id":0},{"id":12}]}));
        s.answer("scopes", json!({"scopes":[]}));
        s
    }

    fn command(s: &Session, token: u64) -> Control {
        Control::ReplComplete {
            at: s.state.paused_at().unwrap(),
            token,
            text: "🐈.ab".into(),
            column_utf16: 4,
        }
    }

    fn request(s: &mut Session, token: u64) -> Value {
        s.control(command(s, token));
        s.take("completions")
    }

    fn reply(s: &Session) -> &ReplReply {
        s.state.completions.as_deref().unwrap()
    }

    #[test]
    fn completions_use_selected_frame_and_utf16_without_evaluating() {
        let mut s = paused(json!({"supportsCompletionsRequest":true}));
        assert_eq!(s.state.completion_triggers, ["."]);
        let q = request(&mut s, 41);
        assert_eq!(
            q["arguments"],
            json!({"frameId":0,"text":"🐈.ab","line":1,"column":5})
        );
        s.reply(
            q,
            json!({"targets":[
                {"label":"alpha","detail":"method","text":"alpha(🐈)","sortText":"001",
                 "start":4,"length":2,"selectionStart":6,"selectionLength":2},
                {"label":"first","start":1,"selectionStart":0},
                {"label":"other"}
            ]}),
        );
        let r = reply(&s);
        assert_eq!(r.token, 41);
        assert_eq!(Some(r.at), s.state.paused_at());
        assert!(r.error.is_none());
        assert_eq!(
            r.items[0],
            ReplItem {
                label: "alpha".into(),
                text: Some("alpha(🐈)".into()),
                detail: "method".into(),
                sort_text: "001".into(),
                start: Some(3),
                length: Some(2),
                selection_start: Some(6),
                selection_length: Some(2),
            }
        );
        assert_eq!(r.items[1].start, Some(0));
        assert_eq!(r.items[1].selection_start, Some(0));
        assert_eq!(
            r.items[2],
            ReplItem {
                label: "other".into(),
                ..Default::default()
            }
        );
        assert!(s.state.console.is_empty() && s.outbox.is_empty());
        s.control(Control::Frame(12));
        s.answer("scopes", json!({"scopes":[]}));
        assert!(s.state.completions.is_none());
        assert_eq!(request(&mut s, 42)["arguments"]["frameId"], 12);
    }

    #[test]
    fn capability_events_update_triggers_and_revoke_pending_requests() {
        let mut s = paused(json!({}));
        s.control(command(&s, 1));
        assert!(reply(&s).error.is_some() && s.outbox.is_empty());
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsCompletionsRequest":true,
            "completionTriggerCharacters":[":","?",":","\n",null,"","->"]}}),
        );
        assert_eq!(s.state.completion_triggers, [":", "?", "->"]);
        s.event(
            "capabilities",
            &json!({"capabilities":{"completionTriggerCharacters":[]}}),
        );
        assert!(s.state.completion_triggers.is_empty() && s.state.supports_completions);
        let q = request(&mut s, 2);
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsCompletionsRequest":false}}),
        );
        s.reply(q, json!({"targets":[{"label":"obsolete"}]}));
        assert!(!s.state.supports_completions && s.state.completions.is_none());
        s.event(
            "capabilities",
            &json!({"capabilities":{"supportsCompletionsRequest":true}}),
        );
        assert!(s.state.completion_triggers.is_empty());
    }

    #[test]
    fn latest_request_wins_even_after_returning_to_the_same_frame() {
        let mut s = paused(json!({"supportsCompletionsRequest":true}));
        let old = request(&mut s, 1);
        let newest = request(&mut s, 2);
        s.reply(newest, json!({"targets":[]}));
        s.reply(old, json!({"targets":[{"label":"late"}]}));
        assert_eq!(reply(&s).token, 2);
        assert!(reply(&s).items.is_empty() && reply(&s).error.is_none());
        let old = request(&mut s, 3);
        let stale_command = command(&s, 4);
        for frame in [12, 0] {
            s.control(Control::Frame(frame));
            s.answer("scopes", json!({"scopes":[]}));
            if frame == 12 {
                s.control(stale_command.clone());
                assert!(s.outbox.is_empty());
            }
        }
        s.reply(old, json!({"targets":[]}));
        assert!(s.state.completions.is_none());
        let old = request(&mut s, 5);
        s.control(Control::Next);
        s.take("next");
        s.control(stale_command);
        s.reply(old, json!({"targets":[]}));
        assert!(s.state.completions.is_none() && s.outbox.is_empty());
    }

    #[test]
    fn failures_and_timeouts_stay_local_to_suggestions() {
        let mut s = paused(json!({"supportsCompletionsRequest":true}));
        let info = s.state.info.clone();
        let old = request(&mut s, 1);
        let new = request(&mut s, 2);
        for q in [old, new] {
            s.receive(
                json!({"type":"response","request_seq":q["seq"],"success":false,
                "command":"completions","message":"unavailable"}),
            )
            .unwrap();
        }
        assert_eq!(reply(&s).token, 2);
        assert!(reply(&s).error.as_ref().unwrap().contains("unavailable"));
        let pending = request(&mut s, 3);
        for p in s.pending.values_mut() {
            if let Pending::Repl(q) = p {
                q.since -= TIMEOUT;
            }
        }
        assert!(s.tick());
        s.reply(pending, json!({"targets":[]}));
        assert!(reply(&s).error.as_ref().unwrap().contains("timed out"));
        assert!(!s.tick());
        let q = request(&mut s, 4);
        s.reply(q, json!({"targets":false}));
        assert!(reply(&s).error.is_some());
        assert_eq!(s.state.info, info);
        assert!(s.state.console.is_empty() && s.outbox.is_empty());
    }

    #[test]
    fn bad_or_oversized_edits_are_not_reinterpreted_at_the_caret() {
        let mut s = paused(json!({"supportsCompletionsRequest":true}));
        for (text, column_utf16) in [
            ("🐈".to_owned(), 1),
            ("x".into(), usize::MAX),
            ("a\nb".into(), 0),
            ("x".repeat(MAX_TEXT + 1), 0),
        ] {
            s.control(Control::ReplComplete {
                at: s.state.paused_at().unwrap(),
                token: 1,
                text,
                column_utf16,
            });
            assert!(s.outbox.is_empty() && reply(&s).error.is_some());
        }
        let q = request(&mut s, 2);
        s.reply(
            q,
            json!({"targets":[{"label":"bad","start":0}, {"label":"bad","length":-1},
            {"label":"bad","text":"ab\ncd"}, {"label":"bad","selectionStart":"0"},
            {"label":"bad","text":"a".repeat(MAX_TEXT+1)}, {"label":"ok"}]}),
        );
        assert_eq!(reply(&s).items.len(), 1);
        assert_eq!(reply(&s).items[0].label, "ok");
        let q = request(&mut s, 3);
        s.reply(
            q,
            json!({"targets":vec![json!({"label":"item"}); MAX_TARGETS+1]}),
        );
        assert_eq!(reply(&s).items.len(), MAX_TARGETS);
    }
}
