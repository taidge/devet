//! Triggered source breakpoints belong to one debug run. DAP ids identify
//! the current bindings only. Workspace ids survive a setBreakpoints reply.
use super::*;
use std::collections::HashSet;

struct Candidate {
    path: PathBuf,
    position: SourcePos,
    parent: u64,
    child: u64,
}

struct Fallback {
    thread: Option<i64>,
    candidates: Vec<Candidate>,
}

#[derive(Default)]
pub(super) struct State {
    fallback: Option<Fallback>,
    // Follow replacement requests for the same path, even across user edits.
    waiting: HashSet<PathBuf>,
    motion: Option<(Instant, Control)>,
}

pub(super) fn same_source(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
            || a.to_string_lossy()
                .replace('/', "\\")
                .trim_start_matches(r"\\?\")
                .eq_ignore_ascii_case(
                    b.to_string_lossy()
                        .replace('/', "\\")
                        .trim_start_matches(r"\\?\"),
                )
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

impl Session {
    pub(super) fn point_active(&self, options: &PointOptions) -> bool {
        !options.disabled
            && options.triggered_by.is_none_or(|parent| {
                parent != 0
                    && options.point_id != 0
                    && self.state.triggered.get(&options.point_id) == Some(&parent)
            })
    }

    pub(super) fn reset_triggers(&mut self) {
        self.state.triggered.clear();
        self.trigger = State::default();
    }

    pub(super) fn cancel_trigger_motion(&mut self) {
        self.trigger.fallback = None;
        self.trigger.motion = None;
    }

    // Use the projection of actual source lines, not potentially stale
    // metadata for a line that is no longer part of the user's points.
    fn identities(&self) -> HashMap<u64, (&Path, SourcePos, &PointOptions)> {
        let mut by_id = HashMap::new();
        let mut duplicate = HashSet::new();
        for (path, line, column, options) in self.settings.positions(&self.launch.points) {
            let position = (line, column);
            if let Some(o) = options
                && line > 0
                && column != Some(0)
                && o.point_id != 0
                && let Some((old, n, _)) = by_id.insert(o.point_id, (path.as_path(), position, o))
                && (old != path.as_path() || n != position)
            {
                duplicate.insert(o.point_id);
            }
        }
        by_id.retain(|id, _| !duplicate.contains(id));
        by_id
    }

    pub(super) fn prune_triggers(&mut self) {
        if self.state.triggered.is_empty() {
            return;
        }
        let mut armed = std::mem::take(&mut self.state.triggered);
        let ids = self.identities();
        armed.retain(|child, parent| {
            ids.contains_key(parent)
                && ids
                    .get(child)
                    .is_some_and(|(_, _, o)| o.triggered_by == Some(*parent))
        });
        self.state.triggered = armed;
    }

    fn candidates(&self, body: &Value) -> Vec<Candidate> {
        let fallback = body["hitBreakpointIds"].is_null();
        if self.state.breakpoints_muted
            || (fallback && body["reason"] != "breakpoint")
            || !self.settings.all().any(|o| o.triggered_by.is_some())
        {
            return vec![];
        }
        let hits: HashSet<_> = items(body, "hitBreakpointIds")
            .iter()
            .filter_map(Value::as_i64)
            .collect();
        if !fallback && hits.is_empty() {
            return vec![];
        }
        let ids = self.identities();
        ids.iter()
            .filter_map(|(&child, &(_, _, o))| {
                let parent = o.triggered_by?;
                if child == parent || o.disabled || self.point_active(o) {
                    return None;
                }
                let &(path, line, source) = ids.get(&parent)?;
                if !self.point_active(source)
                    || self
                        .cursor
                        .extra
                        .as_ref()
                        .is_some_and(|t| t.path == path && (t.line, t.column) == line)
                {
                    return None;
                }
                let rows = self.breakpoints.get(path)?;
                let binding = &rows[rows.binary_search_by_key(&line, |p| p.requested).ok()?];
                if !binding.verified
                    || (!fallback && !binding.id.is_some_and(|id| hits.contains(&id)))
                {
                    return None;
                }
                let mut position = binding.resolved;
                if fallback && line.1.is_none() {
                    // A whole-line breakpoint traditionally matches anywhere
                    // on the line. If there is an inline sibling on the same
                    // line we need a real resolved column to distinguish it.
                    if rows
                        .iter()
                        .any(|other| other.requested.1.is_some() && other.resolved.0 == position.0)
                    {
                        position.1?;
                    } else {
                        position.1 = None;
                    }
                }
                Some(Candidate {
                    path: path.to_owned(),
                    position,
                    parent,
                    child,
                })
            })
            .collect()
    }

    fn arm(&mut self, candidates: Vec<Candidate>) -> bool {
        if candidates.is_empty() || self.state.breakpoints_muted {
            return false;
        }
        // A stackTrace can arrive after editing, removing or disabling a
        // point. Only edges present both at stop time and now are eligible.
        let ids = self.identities();
        let active: Vec<_> = candidates
            .into_iter()
            .filter_map(|hit| {
                let &(_, _, o) = ids.get(&hit.child)?;
                let &(_, _, parent) = ids.get(&hit.parent)?;
                (self.point_active(parent) && !o.disabled && o.triggered_by == Some(hit.parent))
                    .then_some((hit.child, hit.parent))
            })
            .collect();
        let changed = !active.is_empty();
        self.state.triggered.extend(active);
        changed
    }

    // Also covers a move to a new file while waiting, and restoration of
    // the parent's adapter id after removing a synthetic cursor target.
    pub(super) fn track_trigger_update(&mut self, path: &Path) {
        if self.state.phase != Phase::Paused || self.cursor_waiting() {
            return;
        }
        if (self
            .settings
            .lines
            .get(path)
            .is_some_and(|rows| rows.values().any(|o| o.point_id != 0))
            || self
                .settings
                .inline
                .get(path)
                .is_some_and(|rows| rows.values().any(|o| o.point_id != 0)))
            && self.settings.all().any(|o| o.triggered_by.is_some())
        {
            self.trigger.waiting.insert(path.to_owned());
        }
    }

    pub(super) fn trigger_stop(&mut self, body: &Value) {
        // Capture resolved lines before removing a temporary breakpoint.
        // Its replacement clears the adapter ids for the whole source.
        let candidates = self.candidates(body);
        let changed = if body["hitBreakpointIds"].is_null() && !candidates.is_empty() {
            self.trigger.fallback = Some(Fallback {
                thread: body["threadId"].as_i64(),
                candidates,
            });
            false
        } else {
            self.arm(candidates)
        };
        self.cancel_run_to();
        if changed {
            self.sync_cursor_points(None, true);
        }
    }

    pub(super) fn trigger_frame(&mut self, frame: Option<&Value>) {
        let Some(mut fallback) = self.trigger.fallback.take() else {
            return;
        };
        if let Some(f) = frame
            && f["id"].as_i64().is_some()
            && fallback
                .thread
                .is_none_or(|id| Some(id) == self.state.thread)
            && let Some(file) = f["source"]["path"].as_str().filter(|s| !s.is_empty())
            && let Some(line) = f["line"].as_u64().filter(|n| *n > 0)
        {
            let path = self.launch.root.join(file);
            let end = f["endLine"].as_u64().unwrap_or(line).max(line);
            let column = f["column"].as_u64();
            fallback.candidates.retain(|c| {
                let (n, col) = c.position;
                same_source(&path, &c.path)
                    && match col {
                        None => (line..=end).contains(&(n as u64)),
                        Some(col) => n as u64 == line && column == Some(col as u64),
                    }
            });
            if self.arm(fallback.candidates) {
                self.sync_cursor_points(None, true);
            }
        }
        self.resume_trigger_motion();
    }

    pub(super) fn awaiting_trigger_reply(&self, path: &Path) -> bool {
        self.trigger.waiting.contains(path)
    }

    pub(super) fn trigger_reply(&mut self, path: &Path, ok: bool) {
        if !self.trigger.waiting.remove(path) {
            return;
        }
        if !ok && self.trigger.motion.take().is_some() {
            self.state.motion_pending = false;
        }
        self.resume_trigger_motion();
    }

    fn resolving_triggers(&self) -> bool {
        self.trigger.fallback.is_some() || !self.trigger.waiting.is_empty()
    }

    pub(super) fn defer_trigger_motion(&mut self, c: &Control) -> bool {
        if !self.resolving_triggers()
            || !matches!(
                c,
                Control::Continue
                    | Control::Next
                    | Control::StepIn
                    | Control::StepOut
                    | Control::RunTo { .. }
                    | Control::Motion { .. }
            )
        {
            return false;
        }
        if !self.state.motion_pending {
            self.trigger.motion = Some((Instant::now(), c.clone()));
            self.state.motion_pending = true;
        }
        true
    }

    fn resume_trigger_motion(&mut self) {
        if !self.resolving_triggers()
            && !self.trigger_tick()
            && let Some((_, c)) = self.trigger.motion.take()
        {
            self.state.motion_pending = false;
            if !self.ended && self.state.phase == Phase::Paused {
                self.control(c);
            }
        }
    }

    pub(super) fn trigger_tick(&mut self) -> bool {
        if self
            .trigger
            .motion
            .as_ref()
            .is_some_and(|(start, _)| start.elapsed() >= Duration::from_secs(5))
        {
            self.trigger.motion = None;
            self.state.motion_pending = false;
            self.state.info = "Still waiting for triggered breakpoints. Resume cancelled.".into();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn point(id: u64, parent: Option<u64>) -> PointOptions {
        PointOptions {
            point_id: id,
            triggered_by: parent,
            ..Default::default()
        }
    }

    fn chain() -> Session {
        let mut s = fixture();
        let path = s.launch.root.join("main.rs");
        s.launch.points.insert(path.clone(), vec![3, 4, 5]);
        s.settings.lines.insert(
            path,
            BTreeMap::from([
                (3, point(101, None)),
                (4, point(102, Some(101))),
                (5, point(103, Some(102))),
            ]),
        );
        s
    }

    fn launch(s: &mut Session) {
        s.initialize();
        s.answer(
            "initialize",
            json!({"supportsRestartRequest":true, "supportsConditionalBreakpoints":true}),
        );
        s.answer("launch", json!({}));
        s.event("initialized", &json!({}));
    }

    fn set(s: &mut Session, lines: &[usize]) -> Value {
        let msg = s.take("setBreakpoints");
        assert_eq!(msg["arguments"]["lines"], json!(lines));
        msg
    }

    fn running() -> Session {
        let mut s = chain();
        launch(&mut s);
        let first = set(&mut s, &[3]);
        s.reply(
            first,
            json!({"breakpoints":[{"id":30,"line":8,"verified":true}]}),
        );
        assert_eq!(s.state.phase, Phase::Running);
        s
    }

    fn hit(s: &mut Session, id: i64) {
        s.event(
            "stopped",
            &json!({"threadId":3,"reason":"breakpoint","hitBreakpointIds":[id]}),
        );
    }

    #[test]
    fn direct_children_only_and_last_replacement_acknowledges_queued_motion() {
        let mut s = running();
        hit(&mut s, 30);
        assert_eq!(s.state.triggered, BTreeMap::from([(102, 101)]));
        let obsolete = set(&mut s, &[3, 4]);
        s.take("threads");
        s.control(Control::Next);
        s.control(Control::Continue);
        assert!(s.state.motion_pending && s.outbox.is_empty());
        let mut settings = s.settings.clone();
        settings
            .lines
            .values_mut()
            .next()
            .unwrap()
            .get_mut(&4)
            .unwrap()
            .condition = "ok".into();
        s.control(Control::ConfigurePoints(s.launch.points.clone(), settings));
        let next = set(&mut s, &[3, 4]);
        assert_eq!(next["arguments"]["breakpoints"][1]["condition"], "ok");
        s.reply(
            obsolete,
            json!({"breakpoints":[{"verified":true},{"verified":true,"id":4}]}),
        );
        assert!(s.outbox.is_empty());
        s.reply(
            next,
            json!({"breakpoints":[{"verified":true,"id":31},{"verified":true,"id":41}]}),
        );
        s.answer("next", json!({}));
        hit(&mut s, 41);
        set(&mut s, &[3, 4, 5]);
        assert_eq!(s.state.triggered, BTreeMap::from([(102, 101), (103, 102)]));
    }

    #[test]
    fn malformed_or_late_binding_reply_never_releases_a_queued_continue() {
        for timeout in [false, true] {
            let mut s = running();
            hit(&mut s, 30);
            let pending = set(&mut s, &[3, 4]);
            s.take("threads");
            s.control(Control::Continue);
            assert!(s.state.motion_pending && s.outbox.is_empty());
            if timeout {
                s.trigger.motion.as_mut().unwrap().0 -= Duration::from_secs(6);
                assert!(s.trigger_tick());
                assert!(s.state.info.contains("cancelled"));
                s.reply(
                    pending,
                    json!({"breakpoints":[{"verified":true},{"verified":true}]}),
                );
            } else {
                // The adapter omitted the new dependent, so the previous
                // request to continue can no longer be honored safely.
                s.reply(pending, json!({"breakpoints":[{"verified":true}]}));
                assert!(s.state.info.contains("Invalid breakpoint count"));
            }
            assert_eq!(s.state.phase, Phase::Paused);
            assert!(s.outbox.is_empty() && !s.state.motion_pending);
        }
    }

    #[test]
    fn fallback_waits_for_top_frame_and_uses_resolved_location_only_without_ids() {
        let mut s = running();
        let frame = json!({"id":7,"source":{"path":"main.rs"},"line":7,"endLine":8});
        hit(&mut s, 99);
        s.answer("threads", json!({"threads":[{"id":3}]}));
        s.answer("stackTrace", json!({"stackFrames":[frame]}));
        s.take("scopes");
        assert!(s.state.triggered.is_empty());
        s.stopped(3);
        let trace = s.take("stackTrace");
        s.control(Control::Continue);
        assert!(s.outbox.is_empty());
        s.reply(trace, json!({"stackFrames":[frame]}));
        s.take("scopes");
        let sent = set(&mut s, &[3, 4]);
        assert!(s.outbox.is_empty());
        s.reply(
            sent,
            json!({"breakpoints":[{"verified":true},{"verified":true}]}),
        );
        s.answer("continue", json!({}));
        assert_eq!(s.state.phase, Phase::Running);
    }

    #[test]
    fn cross_file_waits_for_all_sources_and_cancels_on_new_stop() {
        let mut s = chain();
        let peer = s.launch.root.join("peer.rs");
        s.launch.points.insert(peer.clone(), vec![5, 6]);
        let mut disabled = point(105, Some(101));
        disabled.disabled = true;
        s.settings.lines.insert(
            peer,
            BTreeMap::from([(5, point(104, Some(101))), (6, disabled)]),
        );
        launch(&mut s);
        let first = set(&mut s, &[3]);
        s.reply(first, json!({"breakpoints":[{"verified":true,"id":30}]}));
        let empty = set(&mut s, &[]);
        s.reply(empty, json!({"breakpoints":[]}));
        hit(&mut s, 30);
        let a = set(&mut s, &[3, 4]);
        let b = set(&mut s, &[5]);
        s.take("threads");
        s.control(Control::Continue);
        s.reply(b, json!({"breakpoints":[{"verified":true}]}));
        assert!(s.outbox.is_empty());
        assert_eq!(s.state.triggered, BTreeMap::from([(102, 101), (104, 101)]));
        s.event("stopped", &json!({"threadId":3,"reason":"exception"}));
        s.take("threads");
        s.reply(
            a,
            json!({"breakpoints":[{"verified":true},{"verified":true}]}),
        );
        assert!(!s.state.motion_pending && s.outbox.is_empty());
    }

    #[test]
    fn synthetic_stop_on_waiting_line_never_arms_next_child() {
        let mut s = chain();
        let path = s.launch.root.join("main.rs");
        s.settings
            .lines
            .get_mut(&path)
            .unwrap()
            .get_mut(&4)
            .unwrap()
            .condition = "ready".into();
        s.initial_target(RunTarget {
            path,
            line: 4,
            column: None,
        });
        launch(&mut s);
        let install = set(&mut s, &[3, 4]);
        assert_eq!(install["arguments"]["breakpoints"][1], json!({"line":4}));
        s.reply(
            install,
            json!({"breakpoints":[{"verified":true,"id":30},{"verified":true,"id":40}]}),
        );
        hit(&mut s, 40);
        set(&mut s, &[3]);
        s.take("threads");
        assert!(s.state.triggered.is_empty());
        assert!(s.state.run_target.is_none());
    }

    #[test]
    fn disabled_keeps_activation_and_reparenting_loses_it() {
        let mut s = running();
        hit(&mut s, 30);
        set(&mut s, &[3, 4]);
        s.take("threads");
        let mut settings = s.settings.clone();
        settings
            .lines
            .values_mut()
            .next()
            .unwrap()
            .get_mut(&4)
            .unwrap()
            .disabled = true;
        s.control(Control::ConfigurePoints(
            s.launch.points.clone(),
            settings.clone(),
        ));
        set(&mut s, &[3]);
        assert_eq!(s.state.triggered.get(&102), Some(&101));
        settings
            .lines
            .values_mut()
            .next()
            .unwrap()
            .insert(4, point(102, Some(999)));
        s.control(Control::ConfigurePoints(s.launch.points.clone(), settings));
        set(&mut s, &[3]);
        assert!(s.state.triggered.is_empty());
    }

    #[test]
    fn restart_clears_armed_children_and_ignores_late_acks() {
        let mut s = running();
        hit(&mut s, 30);
        let stale = set(&mut s, &[3, 4]);
        s.take("threads");
        s.control(Control::Restart);
        assert!(s.state.triggered.is_empty());
        set(&mut s, &[3]);
        s.answer("restart", json!({}));
        let fresh = set(&mut s, &[3]);
        s.reply(
            stale,
            json!({"breakpoints":[{"verified":true,"id":30},{"verified":true,"id":40}]}),
        );
        assert!(s.state.verified.is_empty());
        s.reply(fresh, json!({"breakpoints":[{"verified":true,"id":31}]}));
        hit(&mut s, 30);
        s.take("threads");
        assert!(s.state.triggered.is_empty());
    }
}
