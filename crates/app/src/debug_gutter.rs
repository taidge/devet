//! Gutter actions are bound to a physical source line, independent of the caret.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum GutterAction {
    Add,
    Remove,
    Disable,
    Enable,
    Condition,
    Hits,
    Log,
    Trigger,
    Column(usize),
    Run,
    TestRun,
    TestDebug,
    TestCoverage,
    TestPeek,
    TestReveal,
    Dismiss,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GutterMenu {
    pub id: u64,
    pub x: f64,
    pub y: f64,
    pub line: usize,
    pub column: Option<usize>,
    pub entries: Vec<(GutterAction, &'static str)>,
}

#[derive(Default)]
pub(in crate::app) struct Gutter {
    sequence: u64,
    pending: Option<Target>,
}

impl Gutter {
    pub(super) fn next_id(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }
}

const STALE: &str = "The source or debug session changed. Open the line menu again.";

#[derive(PartialEq)]
struct Target {
    peer: bool,
    right: bool,
    view: u64,
    doc: u64,
    revision: u64,
    path: PathBuf,
    line: usize,
    column: Option<usize>,
    columns: Vec<usize>,
    point: Option<PointOptions>,
    tests: Option<(u64, usize, bool)>,
    serial: u64,
    at: Option<dap::PausedAt>,
    phase: Phase,
    muted: bool,
    busy: bool,
}

impl Target {
    fn entries(&self) -> Vec<(GutterAction, &'static str)> {
        use GutterAction::*;
        let mut entries = if let Some(options) = &self.point {
            let log = !options.log_message.is_empty();
            vec![
                (
                    Remove,
                    if log {
                        "Remove Logpoint"
                    } else {
                        "Remove Breakpoint"
                    },
                ),
                (Condition, "Edit Condition…"),
                (Hits, "Edit Hit Count…"),
                (
                    Log,
                    if log {
                        "Edit Logpoint…"
                    } else {
                        "Add Log Message…"
                    },
                ),
                match (options.disabled, log) {
                    (true, true) => (Enable, "Enable Logpoint"),
                    (true, false) => (Enable, "Enable Breakpoint"),
                    (false, true) => (Disable, "Disable Logpoint"),
                    (false, false) => (Disable, "Disable Breakpoint"),
                },
            ]
        } else {
            vec![
                (Add, "Add Breakpoint"),
                (Condition, "Add Conditional Breakpoint…"),
                (Hits, "Add Hit Count Breakpoint…"),
                (Log, "Add Logpoint…"),
            ]
        };
        if let Some((_, count, failed)) = self.tests {
            let mut testing = vec![];
            if count > 0 {
                testing.push((
                    TestRun,
                    if count == 1 {
                        "Run Test"
                    } else {
                        "Run All Tests on Line"
                    },
                ));
                testing.push((
                    TestDebug,
                    if count == 1 {
                        "Debug Test"
                    } else {
                        "Debug All Tests on Line"
                    },
                ));
                testing.push((
                    TestCoverage,
                    if count == 1 {
                        "Run Test with Coverage"
                    } else {
                        "Run Line with Coverage"
                    },
                ));
            }
            if failed {
                testing.push((TestPeek, "Peek Error"));
            }
            if count > 0 {
                testing.push((TestReveal, "Reveal in Test Explorer"));
            }
            testing.append(&mut entries);
            entries = testing;
        }
        let linked = self
            .point
            .as_ref()
            .is_some_and(|p| p.triggered_by.is_some());
        entries.push((
            Trigger,
            if linked {
                "Edit Triggered Breakpoint…"
            } else {
                "Add Triggered Breakpoint…"
            },
        ));
        if self.column.is_none() {
            entries.extend(
                self.columns
                    .iter()
                    .map(|&c| (Column(c), "Manage inline breakpoint")),
            );
        }
        if self.at.is_some() && !self.busy {
            entries.push((
                Run,
                if self.column.is_some() {
                    "Run to Column"
                } else {
                    "Run to Line"
                },
            ));
        }
        entries
    }
}

impl App {
    fn gutter_target(
        &self,
        peer: bool,
        line: usize,
        column: Option<usize>,
    ) -> Result<Target, String> {
        if self.diff_open()
            || self.process_open()
            || self.quit
            || !self.ui.palette.with_untracked(String::is_empty)
        {
            return Err("Select a source editor first".into());
        }
        let id = if peer {
            self.panes.other
        } else {
            self.tabs.active
        }
        .ok_or(STALE)?;
        let doc = self.tabs.docs.iter().find(|d| d.id == id).ok_or(STALE)?;
        if line == 0 || line > doc.line_count() {
            return Err("Select a source line first".into());
        }
        let path = doc
            .path
            .as_ref()
            .ok_or("Save the file before setting a breakpoint")?;
        let path = self.debug.source_path(path.to_owned());
        let point = self.debug.source_options(&path, line, column);
        let columns = self
            .debug
            .settings
            .inline
            .get(&path)
            .into_iter()
            .flat_map(|v| {
                v.range((line, 1)..=(line, usize::MAX))
                    .map(|(&(_, c), _)| c)
            })
            .collect();
        let state = &self.debug.state;
        Ok(Target {
            peer,
            right: self.panes.right,
            view: self.comparison,
            doc: id,
            revision: doc.revision,
            path: path.clone(),
            line,
            point,
            tests: if column.is_none() {
                self.test_gutter_info(id, line)
            } else {
                None
            },
            column,
            columns,
            serial: self.debug.serial,
            at: state.paused_at(),
            phase: state.phase.clone(),
            muted: self.debug.muted,
            busy: self.debug.stopping
                || state.motion_pending
                || state.restart_pending
                || state.run_target.is_some(),
        })
    }

    pub(in crate::app) fn open_gutter(
        &mut self,
        peer: bool,
        line: usize,
        x: f64,
        y: f64,
    ) -> Result<u64, String> {
        self.open_source_gutter(peer, line, None, x, y)
    }

    pub(in crate::app) fn open_source_gutter(
        &mut self,
        peer: bool,
        line: usize,
        column: Option<usize>,
        x: f64,
        y: f64,
    ) -> Result<u64, String> {
        let target = self.gutter_target(peer, line, column)?;
        self.hide_suggestions();
        self.dismiss_hover();
        self.bindings.cancel();
        let id = self.gutter.next_id();
        let entries = target.entries();
        self.gutter.pending = Some(target);
        set(
            self.ui.gutter,
            Some(GutterMenu {
                id,
                x,
                y,
                line,
                column,
                entries,
            }),
        );
        Ok(id)
    }

    pub(in crate::app) fn close_gutter(&mut self) {
        self.gutter.pending = None;
        set(self.ui.gutter, None);
    }

    pub(in crate::app) fn check_gutter(&mut self) {
        if let Some(target) = &self.gutter.pending
            && self
                .gutter_target(target.peer, target.line, target.column)
                .as_ref()
                .ok()
                != Some(target)
        {
            self.close_gutter();
        }
    }

    pub(super) fn point_prompt(
        &mut self,
        path: PathBuf,
        line: usize,
        column: Option<usize>,
        id: u64,
        revision: u64,
        field: PointField,
    ) {
        let mode = match field {
            PointField::Condition => "debugCondition",
            PointField::Hits => "debugHitCount",
            PointField::Log => "debugLogPoint",
        };
        let original = self.debug.source_options(&path, line, column);
        let initial = field
            .value(&mut original.clone().unwrap_or_default())
            .clone();
        self.debug_prompt(
            mode,
            initial,
            Prompt::Point {
                path,
                line,
                id,
                revision,
                column,
                original,
                field,
            },
        );
    }

    pub(in crate::app) fn gutter_action(
        &mut self,
        id: u64,
        action: GutterAction,
    ) -> Result<(), String> {
        use GutterAction::*;
        if action == Dismiss {
            if id == self.gutter.sequence {
                self.close_gutter();
            }
            return Ok(());
        }
        if id != self.gutter.sequence {
            return Err(STALE.into());
        }
        let target = self.gutter.pending.take().ok_or(STALE)?;
        let menu = self.ui.gutter.get_untracked().ok_or(STALE)?;
        set(self.ui.gutter, None);
        if self
            .gutter_target(target.peer, target.line, target.column)
            .as_ref()
            .ok()
            != Some(&target)
            || !target.entries().iter().any(|(cmd, _)| *cmd == action)
        {
            return Err(STALE.into());
        }
        let Target {
            path,
            line,
            doc,
            revision,
            point,
            column,
            at,
            ..
        } = target;
        match action {
            TestRun | TestDebug | TestCoverage | TestPeek | TestReveal => {
                let op = match action {
                    TestRun => "review",
                    TestDebug => "debug",
                    TestCoverage => "coverage",
                    TestPeek => "peek",
                    _ => "reveal",
                };
                self.test_line_action(doc, line, op)?;
            }
            Column(c) => {
                self.open_source_gutter(target.peer, line, Some(c), menu.x, menu.y)?;
            }
            Add | Remove => {
                if let Some(c) = column {
                    self.toggle_inline(path, line, c)?
                } else {
                    self.toggle_point(path, line)?
                }
            }
            Enable | Disable if column.is_some() => self.inline_action(
                target.serial,
                path,
                line,
                column.unwrap(),
                point.ok_or(STALE)?,
                Some(action == Enable),
            )?,
            Trigger => self.trigger_prompt(path, line, column, doc, revision)?,
            Enable | Disable => self.source_point(
                target.serial,
                path,
                line,
                point.ok_or(STALE)?,
                Some(action == Enable),
            )?,
            Condition | Hits | Log => {
                let field = match action {
                    Condition => PointField::Condition,
                    Hits => PointField::Hits,
                    _ => PointField::Log,
                };
                self.point_prompt(path, line, column, doc, revision, field);
            }
            Run => {
                let at = at.ok_or(STALE)?;
                let target = self.source_run_target(&path, line, column)?;
                self.debug_control(Control::RunTo { at, target })?;
                self.status(format!(
                    "Verifying the temporary breakpoint at line {line}…"
                ));
            }
            Dismiss => unreachable!(),
        }
        Ok(())
    }
}
