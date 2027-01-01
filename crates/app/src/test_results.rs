//! Host operations for retained test runs.
use super::*;
use devet_testing::results::Scope;

use crate::language::Location;
use editor_options::OpenResults;

const GONE: &str = "This test run is no longer available";
const INVALID: &str = "Invalid test result selection";

fn pair(value: &str) -> Result<(u64, &str), String> {
    let (id, rest) = value.split_once(':').ok_or(INVALID)?;
    Ok((id.parse().map_err(|_| INVALID)?, rest))
}

pub(super) fn selection(request: &str) -> Result<(u64, Scope), String> {
    let (id, scope) = pair(request)?;
    let scope = match scope {
        "all" => Scope::All,
        "failed" => Scope::Failed,
        _ => {
            let (kind, index) = scope.split_once(':').ok_or(INVALID)?;
            let index = index.parse().map_err(|_| INVALID)?;
            match kind {
                "case" => Scope::Case(index),
                "step" => Scope::Step(index),
                _ => return Err(INVALID.into()),
            }
        }
    };
    Ok((id, scope))
}

pub(super) enum Retest {
    Backtrace,
    Run,
    Debug,
    Coverage,
}

impl App {
    pub(super) fn result_rows(&self) {
        let ui = self.ui.tools.jobs;
        let s = &self.jobs.tests;
        let empty = s.history.runs().is_empty();
        set(ui.has_results, !empty);
        // Hidden panels don't need a new tree for every batch of output.
        // Always erase stale text on workspace reset or Clear.
        if empty || self.ui.tools.panel_kind.get_untracked() == "test-results" {
            set(ui.results.panel, s.browser.panel(&s.history));
        }
    }

    pub(super) fn show_results(&mut self) {
        set(self.ui.tools.panel_kind, "test-results".into());
        self.suspend_terminal_panel();
        self.result_rows();
        self.render(false);
    }

    pub(super) fn open_on_test_start(&mut self) {
        match self.editor_options.open_results {
            OpenResults::Start => self.show_results(),
            OpenResults::Explorer if self.panel != "testing" => {
                self.panel = "testing";
                self.layout();
                self.render(false);
            }
            _ => {}
        }
    }

    // Re-discover before review. Resolve every selected test against the
    // new collection, then let the ordinary proposal/version checks run.
    pub(super) fn review_result_run(&mut self, request: &str, mode: Retest) -> Result<(), String> {
        let (id, scope) = selection(request)?;
        let s = &self.jobs.tests;
        let ids = s.history.remap(id, scope, &s.cases)?;
        // Historical groups must not turn into an explicit --ignored run
        // when only one ignored test remains. A leaf button is deliberate.
        let record = s.history.get(id).ok_or(GONE)?;
        let explicit = matches!(scope, Scope::Case(_)) || record.explicit_ignored;
        let policy = if explicit {
            IgnorePolicy::Explicit
        } else {
            IgnorePolicy::Respect
        };
        let version = s.version;
        match mode {
            Retest::Debug => return self.review_debug_tests(version, ids, policy),
            Retest::Coverage => return self.review_coverage(version, ids, policy, false),
            Retest::Run | Retest::Backtrace => {
                self.review_tests(version, ids, policy, matches!(mode, Retest::Backtrace))
            }
        }
    }

    pub(super) fn result_location(&self, request: &str, failure: bool) -> Result<Location, String> {
        let (id, index) = pair(request)?;
        let (index, message) = match index.split_once(':') {
            Some((case, msg)) if failure => {
                (case, Some(msg.parse::<usize>().map_err(|_| INVALID)?))
            }
            _ => (index, None),
        };
        let index: usize = index.parse().map_err(|_| INVALID)?;
        let history = &self.jobs.tests.history;
        let record = history.get(id).ok_or(GONE)?;
        let case = record.cases.get(index).ok_or(INVALID)?;
        let specific = message
            .map(|i| {
                history
                    .messages(id, index)
                    .into_iter()
                    .nth(i)
                    .and_then(|m| m.location)
                    .ok_or(INVALID)
            })
            .transpose()?;
        let (path, line, column) = if let Some((path, line, column)) = &specific {
            (path, *line, *column)
        } else if failure {
            let (path, line, col) = history
                .outcomes(id)
                .get(index)
                .and_then(|r| r.location.as_ref())
                .ok_or("No failure location")?;
            (path, *line, *col)
        } else {
            if !case.has_source() {
                return Err("No declaration location for this compiled test".into());
            }
            (&case.path, case.line, 1)
        };
        Ok(Location {
            path: self.checked_test_source(record, path, line)?,
            line,
            column,
        })
    }

    pub(super) fn result_command(&mut self, cmd: &str) -> Result<(), String> {
        if let Some(request) = cmd.strip_prefix("testing.results.inspect:") {
            return self.inspect_test_message(request);
        }
        if let Some(request) = cmd.strip_prefix("testing.results.peek:") {
            return self.peek_result_message(request);
        }
        let s = &mut self.jobs.tests;
        let latest = || {
            s.history
                .runs()
                .front()
                .map(|r| r.id)
                .ok_or("No test results yet")
        };
        match cmd {
            "testing.clearTestResults" => {
                s.clear_results();
                self.reset_coverage();
                self.test_rows();
                return Ok(());
            }
            "testing.showMostRecentOutput" => {
                let id = latest()?;
                s.browser.latest();
                s.browser
                    .apply(&s.history, &format!("testing.results.view:{id}:run"))?;
            }
            "testing.reRunLastRun"
            | "testing.reRunFailedFromLastRun"
            | "testing.coverageLastRun"
            | "testing.coverageFailedFromLastRun"
            | "testing.debugLastRun"
            | "testing.debugFailedFromLastRun" => {
                let scope = if !cmd.ends_with("FailedFromLastRun") {
                    "all"
                } else {
                    "failed"
                };
                let action = if cmd.starts_with("testing.debug") {
                    "debug"
                } else if cmd.starts_with("testing.coverage") {
                    "coverageRun"
                } else {
                    "run"
                };
                let request = format!("testing.results.{action}:{}:{scope}", latest()?);
                return self.result_command(&request);
            }
            "testing.results" => {}
            _ if cmd.starts_with("testing.results.view:") => s.browser.apply(&s.history, cmd)?,
            _ if cmd.starts_with("testing.results.run:")
                || cmd.starts_with("testing.results.trace:")
                || cmd.starts_with("testing.results.coverageRun:")
                || cmd.starts_with("testing.results.debug:") =>
            {
                let (_, request) = cmd.split_once(':').ok_or(GONE)?;
                let (id, _) = selection(request)?;
                s.history.get(id).ok_or(GONE)?;
                if self.job_running() {
                    return Err("Stop the running task first".into());
                }
                return self.scan_tests(cmd);
            }
            _ => {
                let (request, failure) =
                    if let Some(r) = cmd.strip_prefix("testing.results.failure:") {
                        (r, true)
                    } else if let Some(r) = cmd.strip_prefix("testing.results.source:") {
                        (r, false)
                    } else {
                        return Err(INVALID.into());
                    };
                let location = self.result_location(request, failure)?;
                self.close_test_snapshot();
                self.navigate(location);
                return Ok(());
            }
        }
        self.show_results();
        Ok(())
    }
}
