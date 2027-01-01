//! Loss-aware, opt-in debuggee output. Separate stdout/stderr assemblers
//! deliberately run before console filtering, repetition folding and styling.
use super::*;

const MAX_LINE: usize = 16 * 1024;
const MAX_BATCH: usize = 1024 * 1024;
const MAX_ROWS: usize = 4096;
const TRUNCATED: &str = "… [line truncated]";
const OMITTED: &str = "[Debug process output omitted: snapshot limit exceeded]";

#[derive(Default)]
struct Stream {
    text: String,
    truncated: bool,
    cr: bool,
}

impl Stream {
    fn append(&mut self, part: &str) {
        if self.truncated || part.is_empty() {
            return;
        }
        if self.text.len() + part.len() <= MAX_LINE {
            self.text.push_str(part);
            return;
        }
        let room = MAX_LINE - TRUNCATED.len();
        if self.text.len() > room {
            self.text.truncate(self.text.floor_char_boundary(room));
        } else {
            self.text
                .push_str(&part[..part.floor_char_boundary(room - self.text.len())]);
        }
        self.text.push_str(TRUNCATED);
        self.truncated = true;
    }
}

#[derive(Default)]
pub(super) struct Capture {
    streams: [Stream; 2],
    // If both streams end without a line terminator, preserve start order.
    newest: usize,
    bytes: usize,
    omitted: bool,
}

impl Capture {
    fn complete(&mut self, rows: &mut Vec<ProcessLine>, index: usize) {
        let stream = &mut self.streams[index];
        stream.truncated = false;
        // Reserve room for one visible diagnostic. Never silently drop output
        // or let the remainder of a discarded line become a new test result.
        if !self.omitted
            && (rows.len() >= MAX_ROWS - 1
                || self.bytes + stream.text.len() > MAX_BATCH - OMITTED.len())
        {
            self.omitted = true;
            rows.push(ProcessLine {
                stderr: true,
                text: OMITTED.into(),
            });
        }
        if self.omitted {
            stream.text.clear();
        } else {
            self.bytes += stream.text.len();
            rows.push(ProcessLine {
                stderr: index == 1,
                text: std::mem::take(&mut stream.text),
            });
        }
    }

    pub(super) fn push(&mut self, rows: &mut Vec<ProcessLine>, stderr: bool, text: &str) {
        let index = usize::from(stderr);
        for part in text.split_inclusive(['\r', '\n']) {
            let stream = &mut self.streams[index];
            let cr = part.ends_with('\r');
            let end = cr || part.ends_with('\n');
            if std::mem::replace(&mut stream.cr, cr) && part == "\n" {
                continue;
            }
            if !end && stream.text.is_empty() {
                self.newest = index;
            }
            if !self.omitted || !end {
                stream.append(&part[..part.len() - usize::from(end)]);
            }
            if end {
                self.complete(rows, index);
            }
        }
    }
}

impl Session {
    pub(in crate::dap::client) fn capture_output(&mut self) {
        self.capture = Some(Capture::default());
    }

    /// Snapshot metadata persists between posts, process lines do not. Move
    /// them out before cloning so the raw payload never gets duplicated.
    pub(in crate::dap::client) fn snapshot(&mut self) -> Snapshot {
        let process_output = std::mem::take(&mut self.state.process_output);
        if let Some(capture) = &mut self.capture {
            capture.bytes = 0;
            capture.omitted = false;
        }
        Snapshot {
            process_output,
            ..self.state.clone()
        }
    }

    pub(super) fn flush_process_output(&mut self) {
        if let Some(capture) = &mut self.capture {
            for index in [1 - capture.newest, capture.newest] {
                capture.streams[index].cr = false;
                if !capture.streams[index].text.is_empty() {
                    capture.complete(&mut self.state.process_output, index);
                }
            }
        }
    }

    pub(super) fn observe_exit(&mut self, event: &str, body: &Value) -> bool {
        if self.restart_exited() {
            return false;
        }
        if event == "exited"
            && self.state.exit_code.is_none()
            && let Some(code) = body["exitCode"]
                .as_i64()
                .and_then(|n| i32::try_from(n).ok())
        {
            self.state.exit_code = Some(code);
            if self.ended {
                self.state.info = format!("Program exited with code {code}");
            }
        }
        true
    }

    /// During shutdown the session must not react to fresh stops, initialize
    /// requests, or any other event that would enqueue work on a closed wire.
    pub(in crate::dap::client) fn trailing_event(&mut self, message: &Value) -> bool {
        let body = &message["body"];
        match message["event"].as_str() {
            Some("output") => self.console_event(body),
            Some(event @ ("exited" | "terminated")) => return self.observe_exit(event, body),
            _ => {}
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn emit(s: &mut Session, category: &str, text: &str) {
        s.receive(json!({
            "type":"event", "event":"output", "body":{"category":category, "output":text}
        }))
        .unwrap();
    }

    fn line(stderr: bool, text: &str) -> ProcessLine {
        ProcessLine {
            stderr,
            text: text.into(),
        }
    }

    #[test]
    fn only_explicit_capture_sees_raw_process_streams_once_per_post() {
        let mut s = fixture();
        assert!(!SessionPreferences::default().capture_output);
        emit(&mut s, "stdout", "unrelated\n");
        assert!(s.snapshot().process_output.is_empty());
        s.capture_output();
        for category in ["telemetry", "console", "important", ""] {
            emit(&mut s, category, "not process data\n");
        }
        s.adapter_stderr("adapter diagnostic\n");
        emit(&mut s, "stdout", "same\nsame\n测");
        assert_eq!(s.state.console.last().unwrap().text, "测");
        let through = s.state.console.last().unwrap().id;
        s.control(Control::ClearConsole { through });
        assert!(s.state.console.is_empty());
        assert_eq!(
            s.snapshot().process_output,
            [line(false, "same"), line(false, "same")]
        );
        emit(&mut s, "stderr", "er");
        emit(&mut s, "stdout", "试\r");
        assert_eq!(s.snapshot().process_output, [line(false, "测试")]);
        emit(&mut s, "stderr", "ror\r\n");
        emit(&mut s, "stdout", "\n\n\x1b[31mred\x1b[0m\n");
        assert_eq!(
            s.snapshot().process_output,
            [
                line(true, "error"),
                line(false, ""),
                line(false, "\x1b[31mred\x1b[0m")
            ]
        );
        assert!(s.snapshot().process_output.is_empty());
    }

    #[test]
    fn stopping_flushes_tails_in_original_start_order_without_inventing_an_exit() {
        let mut s = fixture();
        s.capture_output();
        emit(&mut s, "stderr", "first");
        emit(&mut s, "stdout", "second");
        emit(&mut s, "stderr", "!");
        assert!(s.snapshot().process_output.is_empty());
        s.finish(Ok(()));
        assert_eq!(s.state.phase, Phase::Ended);
        assert_eq!(s.state.exit_code, None);
        assert_eq!(
            s.snapshot().process_output,
            [line(true, "first!"), line(false, "second")]
        );
        assert!(s.snapshot().process_output.is_empty());
    }

    #[test]
    fn disconnect_ack_is_not_the_end_of_output_or_the_debuggee_exit_code() {
        let mut s = fixture();
        s.capture_output();
        emit(&mut s, "stdout", "before");
        s.event("terminated", &json!({"exitCode":0}));
        assert!(s.ended);
        assert_eq!(s.state.exit_code, None);
        let (tx, rx) = mpsc::sync_channel(8);
        for packet in [
            json!({"type":"response","request_seq":42,"success":true}),
            json!({"type":"event","event":"output","body":{"category":"stdout","output":" and after\n!"}}),
            json!({"type":"event","event":"exited","body":{"exitCode":2147483648i64}}),
            json!({"type":"event","event":"exited","body":{"exitCode":-7}}),
            json!({"type":"event","event":"terminated"}),
        ] {
            tx.send(Input::Protocol(packet)).unwrap();
        }
        drop(tx);
        let wire = Wire {
            messages: mpsc::sync_channel(1).0,
            disconnect: mpsc::sync_channel(1).0,
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        assert_eq!(
            drain_disconnect(&mut s, &rx, 42, deadline, wire),
            (true, true)
        );
        s.finish(Ok(()));
        assert_eq!(s.state.exit_code, Some(-7));
        assert_eq!(s.state.info, "Program exited with code -7");
        assert_eq!(
            s.state.process_output,
            [line(false, "before and after"), line(false, "!")]
        );
    }

    #[test]
    fn restart_separates_old_output_and_ignores_the_outgoing_process_code() {
        let mut s = fixture();
        s.capture_output();
        s.state.phase = Phase::Running;
        s.state.supports_restart = true;
        emit(&mut s, "stdout", "old");
        s.control(Control::Restart);
        let request = s.take("restart");
        s.event("exited", &json!({"exitCode":77}));
        s.event("terminated", &json!({}));
        assert_eq!(s.state.exit_code, None);
        assert!(!s.ended);
        s.event("process", &json!({}));
        emit(&mut s, "stdout", "new");
        s.reply(request, json!({}));
        emit(&mut s, "stdout", " process\n");
        assert_eq!(
            s.snapshot().process_output,
            [line(false, "old"), line(false, "new process")]
        );
        s.event("exited", &json!({"exitCode":0}));
        s.finish(Ok(()));
        assert_eq!(s.state.exit_code, Some(0));
        assert!(s.state.process_output.is_empty());
    }

    #[test]
    fn bounded_batches_flag_overflow_and_never_split_a_discarded_line_into_results() {
        let mut s = fixture();
        s.capture_output();
        let capture = s.capture.as_mut().unwrap();
        let rows = &mut s.state.process_output;
        capture.push(rows, false, &"x".repeat(MAX_LINE - 1));
        capture.push(rows, false, "测");
        capture.push(rows, false, "test a ... ok\n");
        assert_eq!(rows.len(), 1);
        assert!(rows[0].text.len() <= MAX_LINE && rows[0].text.ends_with(TRUNCATED));
        capture.push(rows, true, &"\n".repeat(MAX_ROWS + 40));
        assert_eq!(rows.len(), MAX_ROWS);
        assert_eq!(rows.last(), Some(&line(true, OMITTED)));
        capture.push(rows, false, "partial");
        assert_eq!(s.snapshot().process_output.len(), MAX_ROWS);
        emit(&mut s, "stdout", " tail\n");
        assert_eq!(s.snapshot().process_output, [line(false, "partial tail")]);
        let full = format!("{}\n", "a".repeat(MAX_LINE));
        let capture = s.capture.as_mut().unwrap();
        for _ in 0..=MAX_BATCH / MAX_LINE {
            capture.push(&mut s.state.process_output, false, &full);
        }
        let lines = s.snapshot().process_output;
        assert_eq!(lines.last(), Some(&line(true, OMITTED)));
        assert!(lines.iter().map(|l| l.text.len()).sum::<usize>() <= MAX_BATCH);
    }
}
