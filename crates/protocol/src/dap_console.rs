//! Output from the adapter, the target and the REPL share a bounded history.
use super::*;
#[path = "dap_ansi.rs"]
mod ansi;

const LIMIT: usize = 500;
const WIDTH: usize = 1024;

// Normalize runs across event boundaries, so grouping a repeated line does
// not depend on the adapter's choice of output packet sizes.
fn append_span(spans: &mut Vec<ConsoleSpan>, span: ConsoleSpan) {
    if let Some(last) = spans.last_mut()
        && last.range.end == span.range.start
        && last.style == span.style
    {
        last.range.end = span.range.end;
    } else {
        spans.push(span);
    }
}

#[derive(Default)]
struct Stream {
    kind: ConsoleKind,
    source: Option<ConsoleSource>,
    adapter: bool,
    partial: Option<usize>, // scalar count in the unfinished last row
    cr: bool,
    ansi: ansi::Parser,
}

#[derive(Default)]
struct Meta {
    // Each new occurrence uses one ID. A continuation gets a fresh ID too,
    // so an older ClearConsole can remove exactly the prefix the user saw.
    extensions: Vec<(u64, usize)>, // (revision, byte offset before append)
    complete: bool,
    adapter: bool,
}

#[derive(Default)]
pub(super) struct State {
    serial: u64,
    stream: Stream,
    meta: Vec<Meta>, // same indices as Snapshot.console
}

fn clear_adapter_link(row: &mut ConsoleEntry) {
    if row.source.as_ref().is_some_and(|loc| loc.script.is_some()) {
        row.source = None;
    }
}

fn source(session: &mut Session, body: &Value) -> Option<ConsoleSource> {
    let raw = &body["source"];
    let info = scripts::metadata(&session.launch.root, raw);
    let (path, script) = if info.reference > 0 {
        if session.state.restart_pending || !session.sources.console_source(&info, raw) {
            return None;
        }
        let path = info.path.clone().unwrap_or_else(|| {
            if info.name.is_empty() {
                PathBuf::from(format!("Source #{}", info.reference))
            } else {
                PathBuf::from(&info.name)
            }
        });
        (path, Some(info))
    } else {
        (info.path?, None)
    };
    if path.to_string_lossy().chars().any(char::is_control) || path.as_os_str().len() > 4096 {
        return None;
    }
    let position = |n: &Value| {
        n.as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(1)
            .max(1)
    };
    Some(ConsoleSource {
        script,
        path,
        line: position(&body["line"]),
        column: position(&body["column"]),
    })
}

impl State {
    fn trim(&mut self, rows: &mut Vec<ConsoleEntry>) {
        let drop = rows.len().saturating_sub(LIMIT);
        rows.drain(..drop);
        self.meta.drain(..drop);
    }

    fn segment(
        &mut self,
        rows: &mut Vec<ConsoleEntry>,
        text: &mut String,
        spans: &mut Vec<ConsoleSpan>,
        complete: bool,
    ) {
        if self.stream.partial.is_some() {
            if !text.is_empty() {
                self.serial += 1;
                let last = rows.last_mut().unwrap();
                self.meta
                    .last_mut()
                    .unwrap()
                    .extensions
                    .push((self.serial, last.text.len()));
                last.id = self.serial;
                let offset = last.text.len();
                for mut span in spans.drain(..) {
                    span.range.start += offset;
                    span.range.end += offset;
                    append_span(&mut last.spans, span);
                }
                last.text.push_str(text);
                text.clear();
            }
        } else {
            self.serial += 1;
            rows.push(ConsoleEntry {
                id: self.serial,
                kind: self.stream.kind,
                source: self.stream.source.clone(),
                text: std::mem::take(text),
                spans: std::mem::take(spans),
                count: 1,
            });
            self.meta.push(Meta {
                adapter: self.stream.adapter,
                ..Meta::default()
            });
        }
        let n = rows.len();
        self.meta[n - 1].complete = complete;
        self.stream.partial = (!complete).then(|| rows[n - 1].text.chars().count());
        if complete
            && n >= 2
            && self.meta[n - 2].complete
            && self.meta[n - 2].adapter == self.stream.adapter
            && !matches!(
                self.stream.kind,
                ConsoleKind::Input | ConsoleKind::Result | ConsoleKind::Error
            )
            && rows[n - 2].kind == self.stream.kind
            && rows[n - 2].source == self.stream.source
            && rows[n - 2].text == rows[n - 1].text
            && rows[n - 2].spans == rows[n - 1].spans
            && rows[n - 2].count < u32::MAX
            && self.meta[n - 2].extensions.len() + self.meta[n - 1].extensions.len() <= WIDTH
        {
            rows.pop();
            rows[n - 2].id = self.serial;
            rows[n - 2].count += 1;
            let last = self.meta.pop().unwrap();
            self.meta[n - 2].extensions.extend(last.extensions);
        }
        // Avoid shifting every row on every line of a large output event.
        if rows.len() >= 2 * LIMIT {
            self.trim(rows);
        }
    }

    fn push(
        &mut self,
        snapshot: &mut Snapshot,
        kind: ConsoleKind,
        source: Option<ConsoleSource>,
        text: &str,
        adapter: bool,
        streaming: bool,
    ) {
        if text.is_empty() && streaming {
            return;
        }
        if !streaming
            || self.stream.kind != kind
            || self.stream.source != source
            || self.stream.adapter != adapter
        {
            self.stream = Stream {
                kind,
                source,
                adapter,
                ..Stream::default()
            };
        }
        let rows = Arc::make_mut(&mut snapshot.console);
        let mut part = String::new();
        let mut spans = Vec::new();
        let mut width = self.stream.partial.unwrap_or(0);
        for ch in text.chars() {
            if !self.stream.ansi.visible(ch) {
                continue;
            }
            let after_cr = std::mem::replace(&mut self.stream.cr, ch == '\r');
            if after_cr && ch == '\n' {
                continue;
            }
            if matches!(ch, '\r' | '\n') {
                self.segment(rows, &mut part, &mut spans, true);
                width = 0;
            } else if width < WIDTH {
                let start = part.len();
                part.push(ch);
                let style = self.stream.ansi.style;
                if style != ConsoleStyle::default() {
                    append_span(
                        &mut spans,
                        ConsoleSpan {
                            range: start..part.len(),
                            style,
                        },
                    );
                }
                width += 1;
            }
        }
        if !part.is_empty() || (text.is_empty() && !streaming) {
            self.segment(rows, &mut part, &mut spans, !streaming);
        }
        if !streaming {
            self.stream = Stream::default();
        }
        self.trim(rows);
        legacy(snapshot);
    }

    fn clear(&mut self, snapshot: &mut Snapshot, through: u64) {
        if through <= snapshot.console_cleared || through > self.serial {
            return;
        }
        snapshot.console_cleared = through;
        let rows = Arc::make_mut(&mut snapshot.console);
        let n = rows.partition_point(|row| row.id <= through);
        rows.drain(..n);
        self.meta.drain(..n);
        if rows.is_empty() {
            // Discard unfinished text and escape sequences. Suppress only
            // the pending LF of an already consumed CR from this stream.
            self.stream.partial = None;
            self.stream.ansi = ansi::Parser::default();
        } else {
            // A delayed clear can land inside one merged entry. Reconstruct
            // the first surviving suffix, then retain whole later repetitions.
            let row = &mut rows[0];
            let meta = &mut self.meta[0];
            meta.extensions.retain(|&(id, _)| id > through);
            let whole = row.id - through - meta.extensions.len() as u64;
            row.count = u64::from(row.count).min(whole) as u32;
            if let Some(&(first, offset)) = meta.extensions.first()
                && first == through + 1
            {
                let pieces = meta
                    .extensions
                    .iter()
                    .enumerate()
                    .take_while(|(i, (id, _))| *id == first + *i as u64)
                    .count();
                let mut suffix = row.clone();
                suffix.id = first + pieces as u64 - 1;
                suffix.count = 1;
                suffix.text.drain(..offset);
                suffix.spans.retain_mut(|span| {
                    if span.range.end <= offset {
                        return false;
                    }
                    span.range.start = span.range.start.saturating_sub(offset);
                    span.range.end -= offset;
                    true
                });
                let suffix_meta = Meta {
                    complete: meta.complete,
                    adapter: meta.adapter,
                    extensions: meta
                        .extensions
                        .drain(..pieces)
                        .skip(1)
                        .map(|(id, pos)| (id, pos - offset))
                        .collect(),
                };
                if whole == 0 {
                    *row = suffix;
                    *meta = suffix_meta;
                } else {
                    rows.insert(0, suffix);
                    self.meta.insert(0, suffix_meta);
                    self.trim(rows);
                }
            }
            if self.stream.partial.is_some() {
                self.stream.partial = rows.last().map(|r| r.text.chars().count());
            }
        }
        legacy(snapshot);
    }
}

// The legacy sidebar has no style layer. Mask concealed characters there
// without changing the original output used by Find and Copy.
fn legacy_text(row: &ConsoleEntry) -> String {
    let mut cursor = 0;
    let mut text = String::new();
    for span in row.spans.iter().filter(|s| s.style.hidden) {
        let Some((before, hidden)) = row
            .text
            .get(cursor..span.range.start)
            .zip(row.text.get(span.range.clone()))
        else {
            return " ".repeat(row.text.chars().count());
        };
        text.push_str(before);
        text.extend(hidden.chars().map(|_| ' '));
        cursor = span.range.end;
    }
    text.push_str(&row.text[cursor..]);
    text
}

// Keep the old ungrouped, prefixed 100-line transcript for existing users.
fn legacy(snapshot: &mut Snapshot) {
    let lines = &mut snapshot.output;
    lines.clear();
    for row in snapshot.console.iter().rev() {
        let prefix = match row.kind {
            ConsoleKind::Input => "> ",
            ConsoleKind::Error => "Error: ",
            _ => "",
        };
        let count = (row.count as usize).min(100 - lines.len());
        let mut text = legacy_text(row);
        if !prefix.is_empty() {
            text = prefix.chars().chain(text.chars()).take(WIDTH).collect();
        }
        lines.extend(std::iter::repeat_n(text, count));
        if lines.len() == 100 {
            break;
        }
    }
    lines.reverse();
}

impl Session {
    // Keep the output, never a live link to a recycled reference in a new run.
    pub(super) fn expire_console_sources(&mut self) {
        for row in Arc::make_mut(&mut self.state.console) {
            clear_adapter_link(row);
        }
    }

    pub(in crate::dap::client) fn restore_console(&mut self, history: &[ConsoleEntry]) {
        let rows = Arc::make_mut(&mut self.state.console);
        for entry in &history[history.len().saturating_sub(LIMIT - 1)..] {
            let mut row = entry.clone();
            clear_adapter_link(&mut row);
            row.count = row.count.max(1);
            self.console.serial += u64::from(row.count);
            row.id = self.console.serial;
            rows.push(row);
            self.console.meta.push(Meta {
                complete: true,
                ..Meta::default()
            });
        }
        self.output("── Restarting debug session ──");
    }

    pub(in crate::dap::client) fn console_event(&mut self, body: &Value) {
        let kind = match body["category"].as_str() {
            Some("telemetry") => return,
            Some("stdout") => ConsoleKind::Stdout,
            Some("stderr") => ConsoleKind::Stderr,
            Some("important") => ConsoleKind::Important,
            _ => ConsoleKind::Console,
        };
        if let Some(text) = body["output"].as_str() {
            if let Some(capture) = &mut self.capture
                && matches!(kind, ConsoleKind::Stdout | ConsoleKind::Stderr)
            {
                capture.push(
                    &mut self.state.process_output,
                    kind == ConsoleKind::Stderr,
                    text,
                );
            }
            let location = source(self, body);
            self.console
                .push(&mut self.state, kind, location, text, false, true);
        }
    }

    pub(in crate::dap::client) fn adapter_stderr(&mut self, text: &str) {
        self.console
            .push(&mut self.state, ConsoleKind::Stderr, None, text, true, true);
    }

    pub(in crate::dap::client) fn output(&mut self, text: &str) {
        self.console.push(
            &mut self.state,
            ConsoleKind::Console,
            None,
            text,
            false,
            false,
        );
    }

    pub(in crate::dap::client) fn console_error(&mut self, text: &str) {
        self.console.push(
            &mut self.state,
            ConsoleKind::Error,
            None,
            text,
            false,
            false,
        );
    }

    pub(super) fn evaluation(&mut self, expression: &str, result: Result<&str, &str>) {
        self.console.push(
            &mut self.state,
            ConsoleKind::Input,
            None,
            expression,
            false,
            false,
        );
        match result {
            Ok(value) => self.console.push(
                &mut self.state,
                ConsoleKind::Result,
                None,
                value,
                false,
                false,
            ),
            Err(error) => self.console_error(error),
        }
    }

    pub(super) fn clear_console(&mut self, through: u64) {
        self.console.clear(&mut self.state, through);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn emit(s: &mut Session, category: &str, text: &str) {
        s.receive(
            json!({"type":"event","event":"output","body":{"category":category,"output":text}}),
        )
        .unwrap();
    }

    #[test]
    fn relaunch_history_is_bounded_and_old_fragments_do_not_absorb_new_output() {
        let mut old = fixture();
        emit(&mut old, "stdout", "old\nold\npartial");
        let mut s = fixture();
        s.restore_console(&old.state.console);
        let through = s.state.console.last().unwrap().id;
        emit(&mut s, "stdout", "new\n");
        assert_eq!(s.state.console[0].count, 2);
        assert_eq!(s.state.console[1].text, "partial");
        assert!(s.state.console[2].text.contains("Restarting"));
        s.clear_console(through);
        assert_eq!(s.state.output, ["new"]);
        let mut next = fixture();
        next.restore_console(&vec![ConsoleEntry::default(); LIMIT + 40]);
        assert_eq!(next.state.console.len(), LIMIT);
    }

    #[test]
    fn split_escape_sequences_crlf_and_repeats_stay_with_their_stream() {
        let mut s = fixture();
        emit(&mut s, "stdout", "\x1b[3");
        emit(&mut s, "stdout", "1m红");
        let old = s.state.console.clone();
        emit(&mut s, "telemetry", "private");
        emit(&mut s, "stdout", "色\x1b[0m\r");
        emit(&mut s, "stdout", "\n\x1b]8;;file:///ignored");
        emit(
            &mut s,
            "stdout",
            "\x1b\\\x1b[31m红色\x1b[0m\x1b]8;;\x07\nlast",
        );
        emit(&mut s, "stderr", "error");
        s.adapter_stderr("adapter ");
        s.adapter_stderr("fault\n");
        emit(&mut s, "important", "alert\n");
        emit(&mut s, "custom", "plain");
        assert_eq!(old[0].text, "红");
        assert_eq!(old[0].id, 1);
        assert_eq!(old[0].spans[0].range, 0..3);
        let rows = &s.state.console;
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].count, 2);
        assert_eq!(rows[0].spans.len(), 1);
        assert_eq!(rows[0].spans[0].range, 0..6);
        assert_eq!(
            rows[0].spans[0].style.foreground,
            Some(ConsoleColor::Indexed(1))
        );
        assert_eq!(rows[0].kind, ConsoleKind::Stdout);
        assert_eq!(rows[2].kind, ConsoleKind::Stderr);
        assert_eq!(rows[3].kind, ConsoleKind::Stderr);
        assert_eq!(rows[4].kind, ConsoleKind::Important);
        assert_eq!(rows[5].kind, ConsoleKind::Console);
        assert!(rows.windows(2).all(|w| w[0].id < w[1].id));
        assert_eq!(
            s.state.output,
            [
                "红色",
                "红色",
                "last",
                "error",
                "adapter fault",
                "alert",
                "plain"
            ]
        );
    }

    #[test]
    fn styled_repetitions_use_visible_bytes_and_identical_runs() {
        let mut s = fixture();
        emit(&mut s, "stdout", "same\n\x1b[1;32msame\nsa");
        emit(&mut s, "stdout", "\x1b[2Kme\n\x1b[22msame\n");
        emit(&mut s, "stderr", "same\n");
        let rows = &s.state.console;
        assert_eq!(rows.len(), 4);
        assert!(rows[0].spans.is_empty());
        assert_eq!(rows[1].count, 2);
        assert_eq!(rows[1].spans[0].range, 0..4);
        assert!(rows[1].spans[0].style.bold);
        assert_eq!(
            rows[2].spans[0].style.foreground,
            Some(ConsoleColor::Indexed(2))
        );
        assert!(!rows[2].spans[0].style.bold);
        assert!(rows[3].spans.is_empty());
        assert_eq!(s.state.output, ["same"; 5]);
    }

    #[test]
    fn delayed_clear_rebases_utf8_spans_while_retaining_whole_repeats() {
        let mut s = fixture();
        emit(&mut s, "stdout", "\x1b[31m红\x1b[34m猫");
        let cut = s.state.console[0].id;
        emit(&mut s, "stdout", "🦀\x1b[0m-\x1b[1mx\n");
        emit(
            &mut s,
            "stdout",
            "\x1b[0;31m红\x1b[34m猫🦀\x1b[0m-\x1b[1mx\n",
        );
        assert_eq!(s.state.console[0].count, 2);
        s.clear_console(cut);
        let rows = &s.state.console;
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].text, "🦀-x");
        assert_eq!(rows[0].spans.len(), 2);
        assert_eq!(rows[0].spans[0].range, 0..4);
        assert_eq!(
            rows[0].spans[0].style.foreground,
            Some(ConsoleColor::Indexed(4))
        );
        assert_eq!(rows[0].spans[1].range, 5..6);
        assert!(rows[0].spans[1].style.bold);
        assert_eq!(rows[1].text, "红猫🦀-x");
        assert_eq!(rows[1].spans[1].range, 3..10);
        assert_eq!(rows[1].count, 1);
    }

    #[test]
    fn concealed_output_keeps_search_text_but_masks_the_plain_sidebar() {
        let mut s = fixture();
        emit(&mut s, "stderr", "x\x1b[8m密");
        emit(&mut s, "stderr", "\x1b[31m码\x1b[28m!\n");
        assert_eq!(s.state.console[0].text, "x密码!");
        assert_eq!(s.state.output, ["x  !"]);
        s.adapter_stderr("adapter");
        assert!(s.state.console[1].spans.is_empty());
        s.evaluation("sum", Ok("\x1b[35m42"));
        assert!(s.state.console[2].spans.is_empty());
        assert_eq!(
            s.state.console[3].spans[0].style.foreground,
            Some(ConsoleColor::Indexed(5))
        );
        emit(&mut s, "stdout", "ok");
        assert!(s.state.console[4].spans.is_empty());
    }

    #[test]
    fn clipped_text_still_processes_split_resets_and_clear_discards_partial_escapes() {
        let mut s = fixture();
        emit(
            &mut s,
            "stdout",
            &format!("\x1b[31m{}", "🦀".repeat(WIDTH + 5)),
        );
        emit(&mut s, "stdout", "hidden\x1b[");
        emit(&mut s, "stdout", "0m\r");
        emit(&mut s, "stdout", "\nplain\n\x1b[7mcut\x1b[38;");
        assert_eq!(s.state.console[0].spans[0].range, 0..WIDTH * 4);
        assert!(s.state.console[1].spans.is_empty());
        assert!(s.state.console[2].spans[0].style.inverse);
        s.clear_console(s.state.console[2].id);
        emit(&mut s, "stdout", "fresh\n");
        assert_eq!(s.state.output, ["fresh"]);
        assert!(s.state.console[0].spans.is_empty());
    }

    #[test]
    fn source_and_position_are_part_of_a_repeat() {
        let mut s = fixture();
        for line in [0, 1, 8] {
            s.event("output",&json!({"source":{"path":"src/程序.rs"},"line":line,"column":0,"output":"message\n"}));
        }
        s.event(
            "output",
            &json!({"source":{"path":"https://example.org/a"},"output":"message\n"}),
        );
        let rows = &s.state.console;
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].count, 2);
        assert_eq!(
            rows[0].source,
            Some(ConsoleSource {
                script: None,
                path: s.launch.root.join("src/程序.rs"),
                line: 1,
                column: 1
            })
        );
        assert_eq!(rows[1].source.as_ref().unwrap().line, 8);
        assert!(rows[2].source.is_none());
    }

    #[test]
    fn delayed_clear_preserves_new_repetitions_and_new_fragments() {
        let mut s = fixture();
        emit(&mut s, "stdout", "same\nsame\n");
        let first = s.state.console.last().unwrap().id;
        emit(&mut s, "stdout", "same\nsame\n开");
        let partial = s.state.console.last().unwrap().id;
        emit(&mut s, "stdout", "头");
        s.control(Control::ClearConsole { through: first });
        assert_eq!(s.state.console[0].count, 2);
        assert_eq!(s.state.output, ["same", "same", "开头"]);
        emit(&mut s, "stdout", "结尾\n开头结尾\n");
        assert_eq!(s.state.console[1].count, 2);
        s.control(Control::ClearConsole { through: partial });
        assert_eq!(s.state.output, ["头结尾", "开头结尾"]);
        assert_eq!(s.state.console_cleared, partial);
        let later = s.state.console.last().unwrap().id;
        emit(&mut s, "stdout", "new");
        s.control(Control::ClearConsole { through: later });
        s.control(Control::ClearConsole { through: first });
        assert_eq!(s.state.console_cleared, later);
        emit(&mut s, "stdout", " output\n");
        assert_eq!(s.state.output, ["new output"]);
    }

    #[test]
    fn clearing_a_partial_row_is_a_barrier_even_when_new_text_is_similar() {
        let mut s = fixture();
        emit(&mut s, "stdout", "cut");
        s.control(Control::ClearConsole { through: 1 });
        assert!(s.state.console.is_empty() && s.state.output.is_empty());
        emit(&mut s, "stdout", "new\r");
        assert_eq!(s.state.console[0].id, 2);
        s.control(Control::ClearConsole { through: 2 });
        emit(&mut s, "stdout", "\nnew\n");
        assert_eq!(s.state.output, ["new"]);
        assert_eq!(s.state.console[0].count, 1);
        assert_eq!(s.state.console[0].id, 3);
    }

    #[test]
    fn snapshot_and_legacy_transcript_have_independent_limits() {
        let mut s = fixture();
        let text = (0..1500).map(|n| format!("{n}\n")).collect::<String>();
        emit(&mut s, "stdout", &text);
        assert_eq!(s.state.console.len(), LIMIT);
        assert_eq!(s.state.console[0].text, "1000");
        assert_eq!(s.state.output.len(), 100);
        assert_eq!(s.state.output[0], "1400");
        emit(&mut s, "stdout", &"🦀".repeat(800));
        emit(&mut s, "stdout", &"🦀".repeat(800));
        emit(&mut s, "stdout", "\nend");
        assert_eq!(s.state.console[LIMIT - 2].text.chars().count(), WIDTH);
        assert_eq!(s.state.console[LIMIT - 1].text, "end");
    }
}
