use super::*;
use std::collections::HashSet;

const VERIFY_TIME: Duration = Duration::from_secs(2);

fn run_position(target: &RunTarget, points: &[Breakpoint]) -> SourcePos {
    let exact = (target.line, target.column);
    if points
        .binary_search_by_key(&exact, |bp| bp.requested)
        .is_ok()
    {
        exact
    } else {
        (target.line, None)
    }
}

fn location(bp: &Value, fallback: SourcePos) -> SourcePos {
    let field = |key: &str| {
        bp[key]
            .as_u64()
            .filter(|n| (1..=i32::MAX as u64).contains(n))
            .map(|n| n as usize)
    };
    (
        field("line").unwrap_or(fallback.0),
        field("column").or(fallback.1),
    )
}

fn display((line, col): SourcePos) -> String {
    col.map_or_else(|| line.to_string(), |c| format!("{line}:{c}"))
}

struct Waiting {
    /// Only a command issued at an existing stop may auto-continue.
    paused: Option<PausedAt>,
    since: Option<Instant>,
}

#[derive(Default)]
pub(super) struct Cursor {
    waiting: Option<Waiting>,
    /// The synthetic contribution to the last setBreakpoints payload.
    /// An existing user breakpoint needs no contribution.
    pub(super) extra: Option<RunTarget>,
    failed: HashSet<PathBuf>,
}

impl Session {
    pub(super) fn invalidate_source_bindings(&mut self) {
        // Remember *paths*, not adapter IDs. A change during restart may
        // remove the last breakpoint for a source the adapter still knows.
        self.cursor.failed.clear();
        self.cursor.failed.extend(self.breakpoints.keys().cloned());
        for points in self.breakpoints.values_mut() {
            points.clear();
        }
        self.state.verified.clear();
        self.state.verified_inline.clear();
    }

    pub(super) fn cursor_waiting(&self) -> bool {
        self.state.run_target.is_some() && self.cursor.waiting.is_some()
    }

    fn cursor_problem(&mut self, detail: &str) {
        let message = format!("Run to cursor: {detail}");
        self.output(&message);
        self.state.info = message;
    }

    fn cursor_conflict(&self, target: &RunTarget) -> bool {
        let conditional = |o: &PointOptions| {
            self.point_active(o)
                && (!o.condition.is_empty()
                    || !o.hit_condition.is_empty()
                    || !o.log_message.is_empty())
        };
        !self.state.breakpoints_muted
            && (target
                .column
                .and_then(|column| {
                    self.settings
                        .inline
                        .get(&target.path)?
                        .get(&(target.line, column))
                })
                .is_some_and(conditional)
                || self
                    .launch
                    .points
                    .get(&target.path)
                    .is_some_and(|rows| rows.contains(&target.line))
                    && self
                        .settings
                        .lines
                        .get(&target.path)
                        .and_then(|rows| rows.get(&target.line))
                        .is_some_and(conditional))
    }

    pub(super) fn run_to(&mut self, at: Option<PausedAt>, target: RunTarget) {
        if self.ended || self.state.motion_pending || self.state.run_target.is_some() {
            return;
        }
        match at {
            Some(stop) if self.state.paused_at() != Some(stop) => return,
            None if self.state.phase != Phase::Starting || self.configuring => return,
            _ => {}
        }
        if target.path.as_os_str().is_empty() || target.line == 0 || target.column == Some(0) {
            self.cursor_problem("Invalid source position");
            return;
        }
        if self.cursor_conflict(&target) {
            self.cursor_problem("A conditional breakpoint or logpoint already exists on this line");
            return;
        }
        self.clear_step_targets();
        self.state.run_target = Some(target);
        self.cursor.waiting = Some(Waiting {
            paused: at,
            since: at.map(|_| Instant::now()),
        });
        self.sync_cursor_points(None, false);
    }

    pub(super) fn cancel_run_to(&mut self) {
        self.cursor.waiting = None;
        if self.state.run_target.take().is_some() && self.cursor.extra.is_some() {
            if self.ended || self.state.phase == Phase::Ended {
                self.cursor.extra = None;
            } else {
                self.sync_cursor_points(None, false);
            }
        }
    }

    pub(super) fn cursor_tick(&mut self) -> bool {
        let (Some(wait), Some(target)) = (&self.cursor.waiting, &self.state.run_target) else {
            return false;
        };
        if self.ended || self.state.phase == Phase::Ended {
            self.cancel_run_to();
            return true;
        }
        if let Some(at) = wait.paused
            && (self.state.paused_at() != Some(at) || self.state.motion_pending)
        {
            self.cancel_run_to();
            return true;
        }
        let Some(since) = wait.since else {
            return false;
        };
        if since.elapsed() >= VERIFY_TIME {
            let message = format!(
                "{}:{} · Breakpoint was not verified within 2 seconds",
                target.path.display(),
                target.line
            );
            self.cancel_run_to();
            self.cursor_problem(&message);
            return true;
        }
        // Only the latest source response may authorize a continue. A
        // breakpoint event for a superseded request can precede that reply.
        if self.points_pending(&target.path)
            || !self.breakpoints.get(&target.path).is_some_and(|points| {
                points
                    .binary_search_by_key(&run_position(target, points), |bp| bp.requested)
                    .is_ok_and(|i| points[i].verified)
            })
        {
            return false;
        }
        let at = wait.paused;
        self.cursor.waiting = None;
        if let Some(at) = at {
            self.clear_inspection();
            self.request(
                "continue",
                json!({"threadId":at.thread,"singleThread":false}),
                Pending::Resume,
            );
        }
        true
    }

    fn points_pending(&self, path: &Path) -> bool {
        self.pending
            .values()
            .any(|p| matches!(p,Pending::Points(old) if old==path))
    }

    pub(super) fn points(&mut self, points: Points, settings: PointSettings) {
        let previous = std::mem::replace(&mut self.settings, settings);
        // This is always the latest user configuration, never the projection
        // containing the temporary line. Updates during a run survive cleanup.
        self.launch.points = points;
        self.prune_triggers();
        if self
            .state
            .run_target
            .as_ref()
            .is_some_and(|t| self.cursor_conflict(t))
        {
            self.cursor.waiting = None;
            self.state.run_target = None;
            self.cursor_problem(
                "Cancelled because the target became a conditional breakpoint or logpoint",
            );
        }
        self.sync_cursor_points(Some(&previous), true);
    }

    pub(super) fn sync_cursor_points(&mut self, previous: Option<&PointSettings>, all: bool) {
        if !self.configuring {
            return;
        }
        let old_extra = self.cursor.extra.take();
        let mut points = BTreeMap::<PathBuf, Vec<SourcePos>>::new();
        if all {
            // setBreakpoints replaces a source's entire list. Include an
            // empty list when the user removes a file's last breakpoint.
            for path in self
                .breakpoints
                .keys()
                .chain(self.launch.points.keys())
                .chain(self.settings.inline.keys())
            {
                points.entry(path.clone()).or_default();
            }
        } else {
            // Installing or cancelling a cursor target must not touch any
            // other source, even if a previous set for that source failed.
            let Some(target) = self.state.run_target.as_ref().or(old_extra.as_ref()) else {
                return;
            };
            points.entry(target.path.clone()).or_default();
        }
        // Keep empty paths so disabling the last breakpoint clears an
        // adapter's previous set. Project user settings before adding a
        // temporary target, which must not inherit disabled conditions.
        if !self.state.breakpoints_muted {
            for (path, line, column, o) in self.settings.positions(&self.launch.points) {
                if line > 0
                    && column != Some(0)
                    && o.is_none_or(|o| self.point_active(o))
                    && let Some(rows) = points.get_mut(path)
                {
                    rows.push((line, column));
                }
            }
        }
        if let Some(target) = &self.state.run_target {
            let rows = points.entry(target.path.clone()).or_default();
            if !rows.contains(&(target.line, None)) && !rows.contains(&(target.line, target.column))
            {
                rows.push((target.line, target.column));
                self.cursor.extra = Some(target.clone());
            }
            if let Some(wait) = &mut self.cursor.waiting {
                wait.since.get_or_insert_with(Instant::now);
            }
        }
        for (path, mut lines) in points {
            lines.sort_unstable();
            lines.dedup();
            let options = self.settings.lines.get(&path);
            let inline = self.settings.inline.get(&path);
            let extra = self.cursor.extra.as_ref().filter(|t| t.path == path);
            let old = old_extra.as_ref().filter(|t| t.path == path);
            let user_options = |&(line, column): &SourcePos| {
                if extra.is_some_and(|t| (t.line, t.column) == (line, column)) {
                    return None;
                }
                match column {
                    Some(c) => inline?.get(&(line, c)),
                    None => options?.get(&line),
                }
            };
            // Never silently turn an unsupported condition or logpoint into
            // an ordinary stop. Exclude it from both DAP line lists.
            let mut skipped = vec![];
            lines.retain(|line| {
                let Some(o) = user_options(line) else {
                    return true;
                };
                for ((name, value), supported) in [
                    ("condition", &o.condition),
                    ("hit count", &o.hit_condition),
                    ("logpoint", &o.log_message),
                ]
                .into_iter()
                .zip(self.point_support)
                {
                    if !supported && !value.is_empty() {
                        skipped.push(format!(
                            "{}:{} · Adapter does not support {name}",
                            path.display(),
                            display(*line)
                        ));
                        return false;
                    }
                }
                true
            });
            if extra == old
                && previous.is_none_or(|settings| {
                    options == settings.lines.get(&path) && inline == settings.inline.get(&path)
                })
                && !self.cursor.failed.contains(&path)
                && self
                    .breakpoints
                    .get(&path)
                    .is_some_and(|old| old.iter().map(|b| b.requested).eq(lines.iter().copied()))
            {
                continue;
            }
            self.pending
                .retain(|_, p| !matches!(p,Pending::Points(old) if *old==path));
            let source = json!({"path":path.to_string_lossy(),"name":path.file_name().unwrap_or_default().to_string_lossy()});
            let list: Vec<_> = lines
                .iter()
                .map(|line| {
                    let mut item = json!({"line":line.0});
                    if let Some(column) = line.1 {
                        item["column"] = json!(column);
                    }
                    if let Some(o) = user_options(line) {
                        for (key, value) in [
                            ("condition", &o.condition),
                            ("hitCondition", &o.hit_condition),
                            ("logMessage", &o.log_message),
                        ] {
                            if !value.is_empty() {
                                item[key] = json!(value);
                            }
                        }
                    }
                    item
                })
                .collect();
            self.cursor.failed.remove(&path);
            if self
                .state
                .run_target
                .as_ref()
                .is_some_and(|t| t.path == path)
                && !self.cursor_waiting()
            {
                // Replacing the source while already running still needs a
                // fresh verification, but must never send a second continue.
                self.cursor.waiting = Some(Waiting {
                    paused: None,
                    since: Some(Instant::now()),
                });
            }
            for message in skipped {
                self.output(&message);
            }
            self.breakpoints.insert(
                path.clone(),
                lines
                    .iter()
                    .map(|&line| Breakpoint {
                        id: None,
                        requested: line,
                        resolved: line,
                        verified: false,
                    })
                    .collect(),
            );
            self.track_trigger_update(&path);
            let mut line_numbers: Vec<_> = lines.iter().map(|p| p.0).collect();
            line_numbers.dedup();
            self.request(
                "setBreakpoints",
                json!({
                    "source":source,"breakpoints":list,"lines":line_numbers,"sourceModified":false
                }),
                Pending::Points(path),
            );
        }
        self.verify();
        self.cursor_tick();
        self.configuration_done();
    }

    pub(super) fn verify(&mut self) {
        self.state.verified.clear();
        self.state.verified_inline.clear();
        for (path, rows) in &self.breakpoints {
            let extra = self.cursor.extra.as_ref().filter(|t| t.path == *path);
            for bp in rows {
                if !bp.verified || extra.is_some_and(|t| (t.line, t.column) == bp.requested) {
                    continue;
                }
                match bp.requested {
                    (line, None) => self
                        .state
                        .verified
                        .entry(path.clone())
                        .or_default()
                        .push(line),
                    (line, Some(c)) => self
                        .state
                        .verified_inline
                        .entry(path.clone())
                        .or_default()
                        .push((line, c)),
                }
            }
        }
    }

    pub(super) fn breakpoint_event(&mut self, body: &Value) {
        let bp = &body["breakpoint"];
        let id = bp["id"].as_i64();
        if self.mode_event(body) {
            return;
        }
        if let Some(id) = id
            && self.data_event(id, bp, body["reason"] == "removed")
        {
            return;
        }
        if id.is_some()
            && let Some(binding) = self.bindings.iter_mut().find(|b| b.id == id)
        {
            binding.verified = body["reason"] != "removed" && bp["verified"] == true;
            self.verify_functions();
            return;
        }
        let position = location(bp, (0, None));
        let file = bp["source"]["path"].as_str().map(Path::new);
        let target = self.state.run_target.as_ref();
        let mut removed = false;
        let pending: HashSet<_> = self
            .pending
            .values()
            .filter_map(|p| match p {
                Pending::Points(path) => Some(path),
                _ => None,
            })
            .collect();
        for (path, list) in &mut self.breakpoints {
            if pending.contains(path) || self.cursor.failed.contains(path) {
                continue;
            }
            let run = target
                .filter(|t| t.path == *path)
                .map(|t| run_position(t, list));
            // A missing id can be resolved by source only if there is one
            // unambiguous location. A line-only event must never verify all
            // the inline positions (or resume a synthetic target) together.
            let fallback = if file.is_some_and(|p| trigger::same_source(path, p))
                && position.0 != 0
                && (bp.get("column").is_none() || position.1.is_some())
                && !(id.is_some() && list.iter().any(|p| p.id == id))
            {
                let mut candidates = list.iter().enumerate().filter(|(_, p)| {
                    p.resolved.0 == position.0
                        && position.1.is_none_or(|column| p.resolved.1 == Some(column))
                });
                let first = candidates.next().map(|(i, _)| i);
                if first.is_none() && position.1.is_some() {
                    // A source initially reported only a line. Accept a newly
                    // supplied column for its sole whole-line breakpoint.
                    let mut matches = list
                        .iter()
                        .enumerate()
                        .filter(|(_, p)| p.resolved.0 == position.0);
                    matches
                        .next()
                        .filter(|(_, p)| p.resolved.1.is_none() && matches.next().is_none())
                        .map(|(i, _)| i)
                } else {
                    first.filter(|_| candidates.next().is_none())
                }
            } else {
                None
            };
            for (i, point) in list.iter_mut().enumerate() {
                if (id.is_some() && point.id == id)
                    || (fallback == Some(i) && (id.is_none() || point.id.is_none()))
                {
                    point.id = id.or(point.id);
                    point.resolved = location(bp, point.resolved);
                    point.verified = body["reason"] != "removed" && bp["verified"] == true;
                    if body["reason"] == "removed" && run == Some(point.requested) {
                        removed = true;
                    }
                }
            }
        }
        self.verify();
        if removed {
            self.cancel_run_to();
            self.cursor_problem("The adapter removed the target breakpoint");
        } else {
            self.cursor_tick();
        }
    }

    pub(super) fn points_reply(&mut self, path: PathBuf, result: Result<&Value, &str>) {
        let target = self
            .state
            .run_target
            .as_ref()
            .is_some_and(|t| t.path == path);
        let result = result.and_then(|body| {
            let replies = items(body, "breakpoints");
            // DAP pairs request and response by array index. A short reply
            // is ambiguous and must not authorize a continue on the wrong line.
            let inline = self
                .breakpoints
                .get(&path)
                .is_some_and(|v| v.iter().any(|bp| bp.requested.1.is_some()));
            if (target || inline || self.awaiting_trigger_reply(&path))
                && self
                    .breakpoints
                    .get(&path)
                    .is_none_or(|v| v.len() != replies.len())
            {
                Err(if target {
                    "setBreakpoints: Invalid breakpoint count for run to cursor"
                } else if inline {
                    "setBreakpoints: Invalid breakpoint count for inline breakpoints"
                } else {
                    "setBreakpoints: Invalid breakpoint count for triggered breakpoints"
                })
            } else {
                Ok(replies)
            }
        });
        match result {
            Ok(replies) => {
                let mut errors = vec![];
                if let Some(points) = self.breakpoints.get_mut(&path) {
                    for (point, bp) in points.iter_mut().zip(replies) {
                        point.id = bp["id"].as_i64();
                        point.resolved = location(bp, point.requested);
                        point.verified = bp["verified"] == true;
                        if !point.verified
                            && let Some(message) = bp["message"].as_str()
                        {
                            errors.push(format!(
                                "{}:{} · {message}",
                                path.display(),
                                display(point.requested)
                            ));
                        }
                    }
                }
                for error in errors {
                    self.output(&error);
                }
                self.verify();
                self.cursor_tick();
            }
            Err(error) => {
                self.cursor.failed.insert(path.clone());
                if target {
                    self.cancel_run_to();
                }
                self.output(error);
                self.state.info = error.to_owned();
            }
        }
        // An initially unverified source may depend on the module loading
        // after configurationDone. Keep waiting for an event in that case.
        self.configuration_done();
        self.trigger_reply(&path, result.is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    fn target(s: &Session) -> RunTarget {
        RunTarget {
            path: s.launch.root.join("demo.rs"),
            line: 7,
            column: Some(4),
        }
    }
    fn launch(s: &mut Session) -> Value {
        s.initialize();
        s.answer(
            "initialize",
            json!({
                "supportsConfigurationDoneRequest":true,
                "supportsConditionalBreakpoints":true,
                "supportsHitConditionalBreakpoints":true,
                "supportsLogPoints":true
            }),
        );
        let launch = s.take("launch");
        s.event("initialized", &json!({}));
        launch
    }
    fn paused() -> Session {
        let mut s = fixture();
        let request = launch(&mut s);
        s.answer("configurationDone", json!({}));
        s.reply(request, json!({}));
        s.stopped(3);
        s.answer("stackTrace", json!({"stackFrames":[]}));
        assert!(s.outbox.is_empty());
        s
    }
    fn reject(s: &mut Session, request: Value) {
        s.receive(json!({"type":"response","request_seq":request["seq"],"command":request["command"],"success":false,"message":"rejected"})).unwrap();
    }
    fn cleared(s: &mut Session) {
        let clear = s.take("setBreakpoints");
        assert_eq!(clear["arguments"]["breakpoints"], json!([]));
        assert_eq!(clear["arguments"]["lines"], json!([]));
        s.reply(clear, json!({"breakpoints":[]}));
    }

    #[test]
    fn initial_target_configures_without_user_points_and_expires_at_any_stop() {
        let mut s = fixture();
        let t = target(&s);
        s.run_to(None, t.clone());
        assert!(s.outbox.is_empty() && s.launch.points.is_empty());
        assert!(s.cursor.waiting.as_ref().unwrap().since.is_none());
        let request = launch(&mut s);
        let set = s.take("setBreakpoints");
        assert_eq!(
            set["arguments"]["breakpoints"],
            json!([{"line":7,"column":4}])
        );
        assert!(s.outbox.is_empty());
        s.reply(set, json!({"breakpoints":[{"verified":false,"id":40}]}));
        s.answer("configurationDone", json!({}));
        s.reply(request, json!({}));
        assert!(s.cursor_waiting());
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":40,"verified":true,"line":8}}),
        );
        assert!(!s.cursor_waiting());
        assert_eq!(s.state.run_target, Some(t));
        assert!(s.state.verified.is_empty() && s.outbox.is_empty());
        s.event("stopped", &json!({"reason":"exception","threadId":10}));
        cleared(&mut s);
        s.take("threads");
        assert!(s.state.run_target.is_none() && s.outbox.is_empty());
    }

    #[test]
    fn delayed_verification_resumes_once_and_failed_continue_restores_points() {
        let mut s = paused();
        let at = s.state.paused_at().unwrap();
        let t = target(&s);
        s.run_to(Some(at), t.clone());
        s.run_to(Some(at), t.clone());
        s.control(Control::Continue);
        let set = s.take("setBreakpoints");
        s.event("breakpoint",&json!({"reason":"changed","breakpoint":{"source":{"path":t.path},"line":7,"verified":true}}));
        assert!(s.outbox.is_empty() && s.cursor_waiting() && !s.state.motion_pending);
        s.reply(
            set,
            json!({"breakpoints":[{"id":6,"verified":false,"message":"module pending"}]}),
        );
        assert!(s.outbox.is_empty() && s.cursor_waiting());
        let verified = json!({"reason":"changed","breakpoint":{"id":6,"verified":true}});
        s.event("breakpoint", &verified);
        s.event("breakpoint", &verified);
        let resume = s.take("continue");
        assert_eq!(resume["arguments"]["threadId"], 3);
        assert!(!s.cursor_waiting() && s.state.motion_pending && s.outbox.is_empty());
        reject(&mut s, resume);
        cleared(&mut s);
        assert_eq!(s.state.phase, Phase::Paused);
        assert!(!s.state.motion_pending && s.state.run_target.is_none());
        assert_eq!(s.state.info, "continue: rejected");
    }

    #[test]
    fn stale_stop_frame_cancel_and_timeout_never_authorize_a_late_reply() {
        let mut s = paused();
        let at = s.state.paused_at().unwrap();
        let t = target(&s);
        for stale in [
            PausedAt {
                stop_id: at.stop_id + 1,
                ..at
            },
            PausedAt { thread: 10, ..at },
            PausedAt {
                frame: Some(99),
                ..at
            },
        ] {
            s.run_to(Some(stale), t.clone());
            assert!(s.outbox.is_empty() && s.state.run_target.is_none());
        }
        for action in ["cancel", "timeout", "frame"] {
            s.run_to(Some(at), t.clone());
            let set = s.take("setBreakpoints");
            if action == "frame" {
                s.state.frame = Some(77);
                s.reply(set, json!({"breakpoints":[{"id":5,"verified":true}]}));
                s.state.frame = at.frame;
            } else {
                if action == "cancel" {
                    s.control(Control::CancelRunTo);
                } else {
                    s.cursor.waiting.as_mut().unwrap().since = Some(Instant::now() - VERIFY_TIME);
                    assert!(s.cursor_tick());
                    assert!(s.state.info.contains("2 seconds"));
                }
                s.reply(set, json!({"breakpoints":[{"id":5,"verified":true}]}));
            }
            cleared(&mut s);
            assert!(s.state.run_target.is_none() && !s.cursor_tick() && s.outbox.is_empty());
            assert_eq!(s.state.phase, Phase::Paused);
        }
    }

    #[test]
    fn a_plain_verified_point_is_reused_and_never_removed() {
        let mut s = paused();
        let t = target(&s);
        let points = Points::from([(t.path.clone(), vec![7])]);
        s.control(Control::Points(points.clone()));
        s.answer(
            "setBreakpoints",
            json!({"breakpoints":[{"verified":true,"id":1}]}),
        );
        s.run_to(s.state.paused_at(), t);
        s.answer("continue", json!({}));
        s.cancel_run_to();
        assert!(s.outbox.is_empty() && s.state.run_target.is_none());
        assert_eq!(s.state.verified, points);
        assert_eq!(s.launch.points, points);
    }

    #[test]
    fn user_changes_supersede_inflight_sets_and_survive_a_target_hit() {
        let mut s = paused();
        let t = target(&s);
        let file = t.path.clone();
        let settings = PointSettings::from([(
            file.clone(),
            BTreeMap::from([
                (
                    2,
                    PointOptions {
                        condition: "x > 1".into(),
                        hit_condition: "3".into(),
                        ..Default::default()
                    },
                ),
                (
                    9,
                    PointOptions {
                        log_message: "x={x}".into(),
                        ..Default::default()
                    },
                ),
            ]),
        )]);
        s.run_to(s.state.paused_at(), t);
        let stale = s.take("setBreakpoints");
        let points = Points::from([(file.clone(), vec![2, 9])]);
        s.control(Control::ConfigurePoints(points.clone(), settings.clone()));
        let current = s.take("setBreakpoints");
        assert_eq!(
            current["arguments"]["breakpoints"],
            json!([
                {"line":2,"condition":"x > 1","hitCondition":"3"},
                {"line":7,"column":4},
                {"line":9,"logMessage":"x={x}"}
            ])
        );
        s.reply(stale, json!({"breakpoints":[{"verified":true}]}));
        assert!(s.cursor_waiting() && s.outbox.is_empty());
        s.reply(
            current,
            json!({"breakpoints":[{"verified":true},{"verified":true},{"verified":true}]}),
        );
        assert_eq!(s.state.verified, points);
        s.answer("continue", json!({}));
        s.control(Control::ConfigurePoints(
            Points::from([(file.clone(), vec![9])]),
            settings,
        ));
        let edited = s.take("setBreakpoints");
        assert_eq!(edited["arguments"]["lines"], json!([7, 9]));
        s.reply(
            edited,
            json!({"breakpoints":[{"verified":true},{"verified":true}]}),
        );
        assert_eq!(s.state.verified[&file], [9]);
        assert!(s.outbox.is_empty());
        s.event("stopped", &json!({"threadId":3,"reason":"breakpoint"}));
        let restore = s.take("setBreakpoints");
        assert_eq!(
            restore["arguments"]["breakpoints"],
            json!([{"line":9,"logMessage":"x={x}"}])
        );
        s.reply(restore, json!({"breakpoints":[{"verified":true}]}));
        s.take("threads");
        assert!(s.state.run_target.is_none() && s.outbox.is_empty());
    }

    #[test]
    fn disabled_points_clear_the_adapter_and_keep_their_settings_while_paused() {
        let mut s = paused();
        let path = target(&s).path;
        let points = Points::from([(path.clone(), vec![2, 7])]);
        let options = |disabled| PointOptions {
            disabled,
            condition: "ready".into(),
            hit_condition: "5".into(),
            log_message: "count={n}".into(),
            ..Default::default()
        };
        let configure = |disabled| {
            Control::ConfigurePoints(
                points.clone(),
                PointSettings::from([(
                    path.clone(),
                    BTreeMap::from([
                        (
                            2,
                            PointOptions {
                                disabled: true,
                                ..Default::default()
                            },
                        ),
                        (7, options(disabled)),
                    ]),
                )]),
            )
        };
        s.control(configure(false));
        let first = s.take("setBreakpoints");
        assert_eq!(first["arguments"]["lines"], json!([7]));
        assert_eq!(
            first["arguments"]["breakpoints"],
            json!([
                {"line":7,"condition":"ready","hitCondition":"5","logMessage":"count={n}"}
            ])
        );
        s.reply(
            first.clone(),
            json!({"breakpoints":[{"verified":true,"id":71}]}),
        );
        assert_eq!(s.state.verified[&path], [7]);
        s.control(configure(true));
        assert!(s.state.verified.is_empty());
        cleared(&mut s);
        s.event(
            "breakpoint",
            &json!({"reason":"changed","breakpoint":{"id":71,"verified":true}}),
        );
        assert!(s.state.verified.is_empty());
        assert_eq!(s.settings.lines[&path][&7], options(true));
        assert_eq!(s.launch.points, points);
        s.control(configure(false));
        let restored = s.take("setBreakpoints");
        assert_eq!(restored["arguments"], first["arguments"]);
        s.control(configure(true));
        cleared(&mut s);
        s.reply(restored, json!({"breakpoints":[{"verified":true}]}));
        assert!(s.state.verified.is_empty() && s.outbox.is_empty());
        assert_eq!(s.state.phase, Phase::Paused);
    }

    #[test]
    fn muted_session_still_runs_to_line_without_inheriting_a_condition() {
        let mut s = fixture();
        let t = target(&s);
        let points = Points::from([(t.path.clone(), vec![4, 7])]);
        let settings = PointSettings::from([(
            t.path.clone(),
            BTreeMap::from([(
                7,
                PointOptions {
                    condition: "flag".into(),
                    ..Default::default()
                },
            )]),
        )]);
        s.state.breakpoints_muted = true;
        s.control(Control::ConfigurePoints(points.clone(), settings.clone()));
        s.run_to(None, t.clone());
        let request = launch(&mut s);
        let set = s.take("setBreakpoints");
        assert_eq!(
            set["arguments"]["breakpoints"],
            json!([{"line":7,"column":4}])
        );
        s.reply(set, json!({"breakpoints":[{"verified":true,"id":1}]}));
        s.answer("configurationDone", json!({}));
        s.reply(request, json!({}));
        s.event("stopped", &json!({"threadId":3,"reason":"breakpoint"}));
        cleared(&mut s);
        s.take("threads");
        assert!(s.outbox.is_empty());
        assert!(s.state.verified.is_empty());
        assert!(s.state.run_target.is_none());
        s.control(Control::BreakpointPolicy {
            muted: false,
            enable_all: None,
            points,
            settings,
            functions: vec![],
        });
        let restored = s.take("setBreakpoints");
        assert_eq!(
            restored["arguments"]["breakpoints"],
            json!([{"line":4},{"line":7,"condition":"flag"}])
        );
    }

    #[test]
    fn run_to_a_disabled_logpoint_is_temporary_and_unconditional() {
        let mut s = fixture();
        let t = target(&s);
        let settings = PointSettings::from([(
            t.path.clone(),
            BTreeMap::from([(
                7,
                PointOptions {
                    disabled: true,
                    condition: "flag".into(),
                    hit_condition: "3".into(),
                    log_message: "disabled".into(),
                    ..Default::default()
                },
            )]),
        )]);
        s.control(Control::ConfigurePoints(
            Points::from([(t.path.clone(), vec![7])]),
            settings.clone(),
        ));
        s.run_to(None, t.clone());
        let request = launch(&mut s);
        let set = s.take("setBreakpoints");
        assert_eq!(set["arguments"]["lines"], json!([7]));
        assert_eq!(
            set["arguments"]["breakpoints"],
            json!([{"line":7,"column":4}])
        );
        s.reply(set, json!({"breakpoints":[{"verified":true,"id":71}]}));
        s.answer("configurationDone", json!({}));
        s.reply(request, json!({}));
        assert!(s.state.verified.is_empty());
        assert_eq!(s.state.run_target, Some(t));
        s.event("stopped", &json!({"threadId":3,"reason":"breakpoint"}));
        cleared(&mut s);
        s.take("threads");
        assert_eq!(s.settings, settings);
        assert!(s.state.run_target.is_none() && s.outbox.is_empty());
    }

    #[test]
    fn condition_or_logpoint_on_the_target_is_never_replaced_or_bypassed() {
        let mut s = paused();
        let t = target(&s);
        let points = Points::from([(t.path.clone(), vec![7])]);
        s.run_to(s.state.paused_at(), t.clone());
        let stale = s.take("setBreakpoints");
        for option in [
            PointOptions {
                condition: "flag".into(),
                ..Default::default()
            },
            PointOptions {
                hit_condition: "5".into(),
                ..Default::default()
            },
            PointOptions {
                log_message: "trace".into(),
                ..Default::default()
            },
        ] {
            let settings = PointSettings::from([(t.path.clone(), BTreeMap::from([(7, option)]))]);
            s.control(Control::ConfigurePoints(points.clone(), settings.clone()));
            s.answer("setBreakpoints", json!({"breakpoints":[{"verified":true}]}));
            s.run_to(s.state.paused_at(), t.clone());
            assert_eq!(s.settings, settings);
            assert!(s.state.run_target.is_none() && s.outbox.is_empty());
            assert!(s.state.info.contains("conditional breakpoint"));
        }
        s.reply(stale, json!({"breakpoints":[{"verified":true}]}));
        assert!(s.outbox.is_empty() && !s.state.motion_pending);
    }

    #[test]
    fn rejected_target_and_restore_do_not_deadlock_configuration() {
        let mut s = fixture();
        s.run_to(None, target(&s));
        let request = launch(&mut s);
        let set = s.take("setBreakpoints");
        reject(&mut s, set);
        assert!(s.state.run_target.is_none() && !s.cursor_waiting());
        let clear = s.take("setBreakpoints");
        assert_eq!(clear["arguments"]["lines"], json!([]));
        reject(&mut s, clear);
        assert_eq!(s.state.info, "setBreakpoints: rejected");
        s.answer("configurationDone", json!({}));
        s.reply(request, json!({}));
        assert_eq!(s.state.phase, Phase::Running);
        assert!(s.outbox.is_empty());
        s.control(Control::Points(Points::new()));
        cleared(&mut s);
    }
}
