//! A stack belongs to a stopped thread, independently of the frame selected
//! for inspection. Append pages atomically so a retry keeps the same offset.
use super::*;
use std::collections::HashSet;

const PAGE: usize = 20;
const MAX_FRAMES: usize = 1_000;
const TIMEOUT: Duration = Duration::from_secs(5);

pub(super) struct Request {
    epoch: u64,
    start: usize,
    since: Instant,
}

fn parse(root: &Path, f: &Value, id: i64) -> Frame {
    let source = &f["source"];
    let hint = f["presentationHint"].as_str();
    let is_label = hint == Some("label");
    let script = scripts::metadata(root, source);
    Frame {
        id,
        name: label(&f["name"]),
        is_label,
        deemphasized: matches!(hint, Some("subtle" | "deemphasize"))
            || source["presentationHint"] == "deemphasize",
        has_source: source.is_object(),
        source_reference: script.reference,
        origin: script.origin,
        source_name: script.name,
        path: script.path,
        line: f["line"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(1)
            .max(1),
        column: f["column"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(1)
            .max(1),
        can_restart: f["canRestart"].as_bool(),
        has_instructions: !is_label
            && inspect::reference(&f["instructionPointerReference"]).is_some(),
    }
}

impl Session {
    pub(super) fn request_stack(&mut self, start: usize) {
        let Some(thread) = self.state.thread else {
            return;
        };
        if self.state.phase != Phase::Paused
            || self.state.stack.pending
            || start != self.state.frames.len()
            || start >= MAX_FRAMES
        {
            return;
        }
        let page = &mut self.state.stack;
        page.pending = true;
        page.error.clear();
        let query = Request {
            epoch: page.epoch,
            start,
            since: Instant::now(),
        };
        self.request(
            "stackTrace",
            json!({
                "threadId":thread,"startFrame":start,"levels":PAGE
            }),
            Pending::Stack(query),
        );
    }

    pub(super) fn stack_reply(&mut self, query: Request, result: Result<&Value, &str>) {
        if self.ended
            || self.state.phase != Phase::Paused
            || self.state.stack.epoch != query.epoch
            || !self.state.stack.pending
            || self.state.frames.len() != query.start
        {
            return;
        }
        self.state.stack.pending = false;
        let result = if query.since.elapsed() >= TIMEOUT {
            Err("Loading stack frames timed out")
        } else {
            result.and_then(|body| self.append_stack(query.start, body))
        };
        if let Err(message) = result {
            self.state.stack.error = message.chars().take(512).collect();
            self.state.stack.more = true;
            if query.start == 0 {
                self.trigger_frame(None);
            }
        }
    }

    fn append_stack(&mut self, start: usize, body: &Value) -> Result<(), &'static str> {
        let raw = body["stackFrames"]
            .as_array()
            .ok_or("Missing stack frames")?;
        let total = body["totalFrames"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .or(self.state.stack.total);
        if raw.is_empty() && total.is_some_and(|n| n > start) {
            return Err("Adapter returned an empty page before the end of the stack");
        }
        let mut seen: HashSet<_> = self.state.frames.iter().map(|f| f.id).collect();
        let mut page = Vec::new();
        for f in raw.iter().take(PAGE.min(MAX_FRAMES - start)) {
            let id = f["id"].as_i64().ok_or("Missing stack frame ID")?;
            if !seen.insert(id) {
                return Err("Adapter returned duplicate stack frames");
            }
            page.push(parse(&self.launch.root, f, id));
        }
        let first = page.iter().position(|frame| !frame.is_label);
        let n = start + page.len();
        let total = total.filter(|&count| count >= n);
        let more = total.map_or(raw.len() >= PAGE, |count| count > n);
        let stack = &mut self.state.stack;
        stack.total = total;
        stack.more = more && n < MAX_FRAMES;
        if more && n == MAX_FRAMES {
            stack.error = format!("Stack limited to {MAX_FRAMES} frames");
        }

        // Keep instruction references for previous pages. They are valid
        // until the next stack rebuild, including when the user changes frame.
        for (frame, item) in page.iter().zip(raw) {
            if !frame.is_label && frame.source_reference > 0 {
                self.sources.frame(frame, &item["source"]);
            }
            if !frame.is_label
                && let Some(reference) = inspect::reference(&item["instructionPointerReference"])
            {
                self.inspection
                    .instructions
                    .insert(frame.id, reference.to_owned());
            }
        }
        self.state.frames.extend(page);
        if self.state.frame.is_none()
            && let Some(i) = first
        {
            self.scopes(self.state.frames[start + i].id);
        }
        // Only the first page can identify the source of this stop.
        if start == 0 {
            self.trigger_frame(first.map(|i| &raw[i]));
        }
        Ok(())
    }

    pub(super) fn stack_tick(&mut self) -> bool {
        if !self.state.stack.pending {
            return false;
        }
        let expired = self.pending.iter().find_map(|(&seq, p)| match p {
            Pending::Stack(req) if req.since.elapsed() >= TIMEOUT => Some(seq),
            _ => None,
        });
        if let Some(seq) = expired
            && let Some(Pending::Stack(req)) = self.pending.remove(&seq)
        {
            self.stack_reply(req, Err("Loading stack frames timed out"));
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn page(start: usize, count: usize) -> Value {
        let frames: Vec<_> = (start..start + count)
            .map(|id| {
                json!({
                    "id":id,"name":"recursive","instructionPointerReference":format!("pc:{id}")
                })
            })
            .collect();
        json!({"stackFrames":frames})
    }
    fn paused() -> Session {
        let mut s = fixture();
        s.stopped(3);
        let first = s.take("stackTrace");
        assert_eq!(
            first["arguments"],
            json!({"threadId":3,"startFrame":0,"levels":20})
        );
        assert!(s.state.stack.pending);
        s.reply(first, page(0, PAGE));
        assert!(s.state.stack.more && !s.state.stack.pending);
        assert_eq!(s.state.stack.total, None);
        s.answer("scopes", json!({"scopes":[]}));
        s
    }
    fn action(s: &mut Session, action: StackAction) {
        s.control(Control::Stack {
            key: s.state.stack_key().unwrap(),
            action,
        });
    }
    fn more(s: &mut Session) -> Value {
        let n = s.state.frames.len();
        action(s, StackAction::More(n));
        let req = s.take("stackTrace");
        assert_eq!(req["arguments"]["startFrame"], n);
        assert_eq!(req["arguments"]["levels"], 20);
        req
    }

    #[test]
    fn unknown_total_then_explicit_total_preserves_selection_and_disassembly() {
        let mut s = paused();
        let epoch = s.state.stack.epoch;
        action(&mut s, StackAction::Frame(4));
        s.answer("scopes", json!({"scopes":[]}));
        s.state.supports_disassembly = true;
        s.control(Control::Disassemble {
            stop_id: s.state.stop_id,
            frame: 4,
            offset: 0,
        });
        let code = s.take("disassemble");
        assert_eq!(code["arguments"]["memoryReference"], "pc:4");
        s.reply(
            code,
            json!({"instructions":[{"address":"0x10","instruction":"nop"}]}),
        );
        let disassembly = s.state.disassembly.clone();
        assert!(disassembly.is_some());
        let req = more(&mut s);
        action(&mut s, StackAction::More(20));
        assert!(s.outbox.is_empty() && s.state.stack.pending);
        let mut batch = page(20, 2);
        batch["totalFrames"] = json!(23);
        s.reply(req, batch);
        assert_eq!(s.state.stack.total, Some(23));
        assert_eq!(s.state.frame, Some(4));
        assert_eq!(s.state.stack.epoch, epoch);
        assert_eq!(s.state.disassembly, disassembly);
        assert!(s.state.stack.more && s.outbox.is_empty());
        action(&mut s, StackAction::More(20));
        assert!(s.outbox.is_empty());
        let req = more(&mut s);
        s.reply(req, page(22, 1));
        assert_eq!(s.state.frames.len(), 23);
        assert!(!s.state.stack.more && s.outbox.is_empty());
        assert_eq!(s.inspection.instructions[&4], "pc:4");
        assert_eq!(s.inspection.instructions[&22], "pc:22");
        action(&mut s, StackAction::Frame(22));
        assert_eq!(s.take("scopes")["arguments"]["frameId"], 22);
    }

    #[test]
    fn labels_are_not_frames_and_sources_preserve_presentation_metadata() {
        let mut s = fixture();
        s.stopped(3);
        s.answer("stackTrace",json!({"totalFrames":3,"stackFrames":[
            {"id":8,"presentationHint":"label","name":"async"},
            {"id":9,"presentationHint":"subtle","source":{"name":"generated","origin":"runtime"}},
            {"id":10,"source":{"path":"file.rs","presentationHint":"deemphasize"}}
        ]}));
        assert_eq!(s.take("scopes")["arguments"]["frameId"], 9);
        let rows = &s.state.frames;
        assert!(rows[0].is_label && !rows[0].has_source);
        assert!(rows[1].deemphasized && rows[1].has_source);
        assert_eq!(rows[1].origin, "runtime");
        assert_eq!(rows[1].source_name, "generated");
        assert!(rows[2].deemphasized && rows[2].has_source);
        assert_eq!(rows[2].path, Some(s.launch.root.join("file.rs")));
        action(&mut s, StackAction::Frame(8));
        s.control(Control::Frame(8));
        assert_eq!(s.state.frame, Some(9));
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn malformed_duplicate_and_expired_pages_are_atomic_and_retryable() {
        let mut s = paused();
        let before = s.state.frames.clone();
        for bad in [
            page(0, 20),
            json!({"stackFrames":[{"id":20},{"id":1}]}),
            json!({"stackFrames":[{"id":20},{}]}),
            json!({"totalFrames":21,"stackFrames":[]}),
        ] {
            let req = more(&mut s);
            s.reply(req, bad);
            assert_eq!(s.state.frames, before);
            assert!(!s.inspection.instructions.contains_key(&20));
            assert!(
                s.state.stack.more && !s.state.stack.pending && !s.state.stack.error.is_empty()
            );
        }
        let stale = more(&mut s);
        for p in s.pending.values_mut() {
            if let Pending::Stack(q) = p {
                q.since -= TIMEOUT;
            }
        }
        assert!(s.tick() && s.state.stack.error.contains("timed out"));
        let fresh = more(&mut s);
        s.reply(stale, page(20, 10));
        assert!(s.state.stack.pending);
        s.reply(fresh, page(20, 3));
        assert_eq!(s.state.frames.len(), 23);
        assert!(!s.state.stack.more && s.state.stack.error.is_empty());
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn initial_failure_retries_offset_zero_and_empty_final_page_stops() {
        let mut s = fixture();
        s.stopped(3);
        let info = s.state.info.clone();
        let req = s.take("stackTrace");
        s.receive(json!({"type":"response","command":"stackTrace","request_seq":req["seq"],"success":false,"message":"try again"})).unwrap();
        assert!(s.state.stack.error.contains("try again"));
        assert_eq!(s.state.info, info);
        let retry = more(&mut s);
        s.reply(retry, page(0, PAGE));
        s.answer("scopes", json!({"scopes":[]}));
        let req = more(&mut s);
        s.reply(req, page(PAGE, 0));
        assert_eq!(s.state.frames.len(), PAGE);
        assert!(!s.state.stack.more && s.state.stack.error.is_empty());
        assert!(s.outbox.is_empty());
    }

    #[test]
    fn old_pages_and_controls_expire_even_for_same_thread_frame_and_stop() {
        let mut s = paused();
        let old = s.state.stack_key().unwrap();
        let stale = more(&mut s);
        s.event("invalidated", &json!({"areas":["stacks"]}));
        s.answer("threads", json!({"threads":[{"id":3},{"id":10}]}));
        s.answer("stackTrace", page(0, 20));
        s.answer("scopes", json!({"scopes":[]}));
        assert_eq!(s.state.paused_at(), Some(old.at));
        assert!(s.state.stack.epoch > old.epoch);
        s.reply(stale, page(20, 3));
        for a in [
            StackAction::Thread(10),
            StackAction::Frame(8),
            StackAction::More(20),
        ] {
            s.control(Control::Stack {
                key: old,
                action: a,
            });
        }
        assert_eq!(s.state.frames.len(), 20);
        assert!(s.outbox.is_empty());
        let stale = more(&mut s);
        action(&mut s, StackAction::Thread(10));
        s.reply(stale, page(20, 3));
        assert!(s.state.frames.is_empty());
        let initial = s.take("stackTrace");
        assert_eq!(initial["arguments"]["threadId"], 10);
        s.event("continued", &json!({}));
        s.reply(initial, page(0, 3));
        assert!(s.state.frames.is_empty() && !s.state.stack.pending);
    }

    #[test]
    fn loaded_frames_never_exceed_cap() {
        let mut s = paused();
        for offset in (PAGE..MAX_FRAMES).step_by(PAGE) {
            let req = more(&mut s);
            let mut batch = page(offset, PAGE);
            batch["totalFrames"] = json!(MAX_FRAMES + 1);
            s.reply(req, batch);
        }
        assert_eq!(s.state.frames.len(), MAX_FRAMES);
        assert!(!s.state.stack.more && !s.state.stack.error.is_empty());
        action(&mut s, StackAction::More(MAX_FRAMES));
        assert!(s.outbox.is_empty());
    }
}
