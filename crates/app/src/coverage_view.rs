//! Report tree, command palette and source navigation.
use super::*;
const EMPTY: &str = "No coverage yet. Run tests with coverage first";
const STALE: &str = "Coverage changed. Select the row again";
const CHANGED: &str = "Source changed. Save and collect coverage again";
const PAGE_SIZE: usize = 200;

fn percent(stats: Stats, method: &str) -> u8 {
    let p = match method {
        "statement" => stats.lines.percent(),
        "minimum" => stats
            .lines
            .percent()
            .min(stats.functions.percent())
            .min(stats.branches.percent()),
        _ => stats.total().percent(),
    };
    // Don't display fully covered when even one statement is missing.
    if p >= 100. {
        100
    } else {
        p.round().min(99.) as u8
    }
}
fn color(p: u8, thresholds: Option<[u8; 3]>) -> &'static str {
    thresholds
        .unwrap_or([0, 60, 90])
        .into_iter()
        .zip(["low", "mid", "high"])
        .filter(|&(cutoff, _)| cutoff != 0 && cutoff <= p)
        .max_by_key(|(t, _)| *t)
        .map_or("low", |(_, name)| name)
}
fn detail(stats: Stats) -> String {
    [
        (stats.lines, "lines"),
        (stats.functions, "functions"),
        (stats.branches, "branches"),
    ]
    .into_iter()
    .filter(|(n, _)| n.total > 0)
    .map(|(n, label)| format!("{}/{} {label}", n.covered, n.total))
    .collect::<Vec<_>>()
    .join(" · ")
}
fn toggle(paths: &mut HashSet<PathBuf>, path: &Path) {
    if !paths.remove(path) {
        paths.insert(path.to_owned());
    }
}

use devet_testing::results::{Record, Scope};

fn coverage_key(request: &str) -> Result<CoverageKey, String> {
    let (run, scope) = test_results::selection(request)?;
    let scope = match scope {
        Scope::All => CoverageScope::All,
        Scope::Step(i) => CoverageScope::Step(i),
        Scope::Case(i) => CoverageScope::Case(i),
        Scope::Failed => return Err(STALE.into()),
    };
    Ok(CoverageKey { run, scope })
}
fn scope_name(run: &Record, scope: CoverageScope) -> String {
    match scope {
        CoverageScope::All => "All tests".into(),
        CoverageScope::Step(i) => {
            let case = &run.cases[run
                .steps
                .iter()
                .position(|step| *step == i)
                .expect("validated coverage target")];
            format!("{} · {}", case.package, case.target)
        }
        CoverageScope::Case(i) => {
            let case = &run.cases[i];
            format!("{} · {} · {}", case.name, case.package, case.target)
        }
    }
}

impl App {
    pub(in crate::app) fn refresh_coverage_settings(&mut self) {
        if self.jobs.tests.history.selected_coverage().is_some() {
            self.rebuild_coverage();
        }
    }

    pub(super) fn rebuild_coverage(&mut self) {
        let history = &self.jobs.tests.history;
        let state = &mut self.jobs.coverage;
        let selected = history.selected_coverage();
        if state.rendered != selected {
            state.expanded.clear();
            state.collapsed.clear();
            state.start = 0;
            state.rendered = selected;
        }
        let Some(key) = selected else {
            state.visible = false;
            state.rows.clear();
            state.explorer_labels.clear();
            set(
                self.ui.tools.jobs.coverage,
                CoveragePanel {
                    available: history.runs().iter().any(|r| r.reports().is_some()),
                    ..Default::default()
                },
            );
            self.ui.viewport.coverage_marks(None);
            self.ui.peer.coverage_marks(None);
            self.tree();
            self.render(false);
            return;
        };
        let record = history.get(key.run).expect("selected coverage run");
        let reports = record.reports().expect("selected coverage reports");
        let report = history.report(key).expect("selected coverage scope");
        let method = &self.editor_options.coverage_percent;
        let stats = report.stats;
        let files = report.files.len();
        let rows = report.rows(&self.root, state.sort, &state.collapsed, &state.expanded);
        let mut explorer = HashMap::<PathBuf, Stats>::new();
        if state
            .explorer
            .unwrap_or(!self.editor_options.no_coverage_explorer)
        {
            for (path, file) in &report.files {
                for node in path
                    .ancestors()
                    .take_while(|&n| n != self.root && n.starts_with(&self.root))
                {
                    *explorer.entry(node.to_owned()).or_default() += file.stats;
                }
            }
        }
        let labels = explorer
            .into_iter()
            .map(|(p, s)| (p, format!("{}%", percent(s, method))))
            .collect();
        let tree_changed = state.explorer_labels != labels;
        state.explorer_labels = labels;
        state.rows = rows;
        // Jobs.picker survives a workspace reset. Never recycle a row ID
        // across filter, sort, report, or workspace transitions.
        self.jobs.picker += 1;
        state.epoch = self.jobs.picker;
        let epoch = state.epoch;
        let sort = match state.sort {
            Sort::Coverage => "Coverage",
            Sort::Name => "Name",
            Sort::Location => "Location",
        };
        let mut panel = CoveragePanel {
            available: true,
            visible: state.visible,
            inline: state.inline,
            toolbar: state
                .toolbar
                .unwrap_or(!self.editor_options.no_coverage_toolbar),
            run: key.run,
            close: Some(format!("testing.coverage.close:{key}")),
            by_target: !reports.targets.is_empty(),
            by_test: !reports.individual.is_empty(),
            filtered: matches!(key.scope, CoverageScope::Case(_)),
            heading: format!(
                "{}% covered · {files} {}",
                percent(stats, method),
                if files == 1 { "file" } else { "files" }
            ),
            detail: detail(stats),
            filter: format!("{sort} · {}", scope_name(record, key.scope)),
            ..Default::default()
        };
        let end = state.rows.len();
        state.start = state
            .start
            .min(end.saturating_sub(1) / PAGE_SIZE * PAGE_SIZE);
        for (i, row) in state
            .rows
            .iter()
            .enumerate()
            .skip(state.start)
            .take(PAGE_SIZE)
        {
            let value = percent(row.stats, method);
            let expanded = if row.folder {
                !state.collapsed.contains(&row.path)
            } else {
                state.expanded.contains(&row.path)
            };
            let toggle = format!("testing.coverage.toggle:{epoch}:{i}");
            panel.rows.push(CoverageRow {
                label: row.label.clone(),
                title: format!("{} · {}", row.label, detail(row.stats)),
                depth: row.depth,
                expanded: row.expandable.then_some(expanded),
                open: if row.folder {
                    toggle.clone()
                } else {
                    format!("testing.coverage.open:{epoch}:{i}")
                },
                toggle,
                percent: value,
                tone: color(value, self.editor_options.coverage_thresholds),
            });
        }
        panel.previous = (state.start > 0).then(|| {
            format!(
                "testing.coverage.page:{epoch}:{}",
                state.start.saturating_sub(PAGE_SIZE)
            )
        });
        panel.next = (state.start + PAGE_SIZE < end)
            .then(|| format!("testing.coverage.page:{epoch}:{}", state.start + PAGE_SIZE));
        set(self.ui.tools.jobs.coverage, panel);
        if tree_changed {
            self.tree();
        } else {
            self.layout();
        }
        self.render(false);
    }

    pub(in crate::app::tasks) fn coverage_choices(&self, kind: &str, query: &str) -> Vec<Item> {
        let history = &self.jobs.tests.history;
        let state = &self.jobs.coverage;
        let mut choices = Vec::new();
        let mut add = |label: String, detail: String, command: String| {
            if label.to_lowercase().contains(query) || detail.to_lowercase().contains(query) {
                choices.push(Item {
                    label,
                    detail,
                    action: Action::Cmd(command),
                    active: false,
                    icon: "testing".into(),
                    depth: 0,
                });
            }
        };
        if kind == "coverageHistory" {
            for record in history.runs() {
                let Some(reports) = record.reports() else {
                    continue;
                };
                let total = &reports.all;
                let pct = percent(total.stats, &self.editor_options.coverage_percent);
                let id = record.id;
                add(
                    format!("Coverage #{id}"),
                    format!(
                        "{:?} · {} tests · {pct}% · {} files",
                        record.status,
                        record.cases.len(),
                        total.files.len()
                    ),
                    format!("testing.coverage.select:{id}:all"),
                );
            }
            return choices;
        }
        let epoch = state.epoch;
        let Some(record) = history
            .selected_coverage()
            .and_then(|key| history.get(key.run))
        else {
            return choices;
        };
        let Some(reports) = record.reports() else {
            return choices;
        };
        if kind == "coverageSort" {
            for (index, (sort, name)) in [
                (Sort::Location, "Location"),
                (Sort::Name, "Name"),
                (Sort::Coverage, "Coverage"),
            ]
            .into_iter()
            .enumerate()
            {
                add(
                    format!("Sort by {name}"),
                    if state.sort == sort {
                        "Current".into()
                    } else {
                        String::new()
                    },
                    format!("testing.coverage.sort:{epoch}:{index}"),
                );
            }
        } else if kind == "coverageTarget" {
            add(
                "All targets".into(),
                detail(reports.all.stats),
                format!("testing.coverage.target:{epoch}:0"),
            );
            for (index, r) in &reports.targets {
                add(
                    scope_name(record, CoverageScope::Step(*index)),
                    detail(r.stats),
                    format!("testing.coverage.target:{epoch}:{}", index + 1),
                );
            }
        } else {
            add(
                "All tests".into(),
                detail(reports.all.stats),
                format!("testing.coverage.filter:{epoch}:0"),
            );
            let path = self.tabs.current().and_then(|d| d.path.as_ref());
            for (i, r) in &reports.individual {
                if kind == "coverageFileFilter"
                    && !path
                        .is_some_and(|p| r.files.get(p).is_some_and(|f| f.stats.lines.covered > 0))
                {
                    continue;
                }
                add(
                    scope_name(record, CoverageScope::Case(*i)),
                    detail(r.stats),
                    format!("testing.coverage.filter:{epoch}:{}", i + 1),
                );
            }
        }
        choices
    }
    fn go_to_miss(&mut self, next: bool) -> Result<(), String> {
        let (doc, ed) = self.active().ok_or("Open a covered source file first")?;
        if doc.dirty() {
            return Err(CHANGED.into());
        }
        let path = doc.path.clone().ok_or(EMPTY)?;
        let from = ed.cursor(doc).0;
        let line = self
            .coverage_file(&path)?
            .missed(from, next)
            .ok_or("No missed lines in this file")?;
        self.open(path, Some((line, 1)))
    }

    fn coverage_file(&self, path: &Path) -> Result<&coverage::File, String> {
        let history = &self.jobs.tests.history;
        let file = history
            .selected_coverage()
            .and_then(|key| history.report(key))
            .and_then(|r| r.files.get(path))
            .ok_or("File is outside this report")?;
        if work_file(&self.root, path).as_deref() != Some(path)
            || self.tabs.docs.iter().any(|d| {
                d.path.as_deref() == Some(path)
                    && (d.dirty() || source_key(&d.text) != file.source_key)
            })
            || source_key(&workspace::read(path)?) != file.source_key
        {
            return Err(CHANGED.into());
        }
        Ok(file)
    }

    pub(in crate::app::tasks) fn coverage_command(&mut self, cmd: &str) -> Result<(), String> {
        let history = &mut self.jobs.tests.history;
        let selected = history.selected_coverage();
        if cmd == "testing.coverage.clear" {
            history.clear_coverage();
        } else if cmd == "testing.coverage.close" {
            history.select_coverage(None)?;
        } else if let Some(request) = cmd.strip_prefix("testing.coverage.close:") {
            if selected != Some(coverage_key(request)?) {
                return Err(STALE.into());
            }
            history.select_coverage(None)?;
        } else if cmd == "testing.openCoverage" || cmd.starts_with("testing.coverage.select:") {
            let key = if let Some(request) = cmd.strip_prefix("testing.coverage.select:") {
                coverage_key(request)?
            } else {
                selected
                    .or_else(|| {
                        history
                            .runs()
                            .iter()
                            .find(|r| r.reports().is_some())
                            .map(|record| CoverageKey {
                                run: record.id,
                                scope: CoverageScope::All,
                            })
                    })
                    .ok_or(EMPTY)?
            };
            history.select_coverage(Some(key))?;
            self.jobs.coverage.visible = true;
            self.panel = "testing";
            self.focus(Focus::Code);
        } else if cmd == "testing.coverage.history" {
            if !history.runs().iter().any(|r| r.reports().is_some()) {
                return Err(EMPTY.into());
            }
            self.job_picker("coverageHistory");
            return Ok(());
        } else {
            let key = selected.ok_or(EMPTY)?;
            return self.edit_coverage_view(key, cmd);
        }
        self.rebuild_coverage();
        self.result_rows();
        Ok(())
    }

    fn edit_coverage_view(&mut self, key: CoverageKey, cmd: &str) -> Result<(), String> {
        let history = &mut self.jobs.tests.history;
        let reports = history
            .get(key.run)
            .and_then(Record::reports)
            .ok_or(EMPTY)?;
        let state = &mut self.jobs.coverage;
        match cmd {
            "testing.coverage.targets" => {
                if reports.targets.is_empty() {
                    return Err("No individual target reports".into());
                }
                self.job_picker("coverageTarget");
                return Ok(());
            }
            "testing.toggleInlineCoverage" => state.inline = !state.inline,
            "testing.toggleCoverageInExplorer" => {
                state.explorer = Some(
                    !state
                        .explorer
                        .unwrap_or(!self.editor_options.no_coverage_explorer),
                )
            }
            "testing.coverageToggleToolbar" => {
                state.toolbar = Some(
                    !state
                        .toolbar
                        .unwrap_or(!self.editor_options.no_coverage_toolbar),
                )
            }
            "testing.coverageViewChangeSorting" => {
                self.job_picker("coverageSort");
                return Ok(());
            }
            "testing.coverageFilterToTest" | "testing.coverageFilterToTestInEditor" => {
                if reports.individual.is_empty() {
                    return Err("Use Collect Coverage by Test to enable filtering".into());
                }
                self.job_picker(if cmd.ends_with("InEditor") {
                    "coverageFileFilter"
                } else {
                    "coverageFilter"
                });
                return Ok(());
            }
            "testing.coverage.goToNextMissedLine" | "testing.coverage.goToPreviousMissedLine" => {
                return self.go_to_miss(cmd.ends_with("NextMissedLine"));
            }
            "testing.coverageViewCollapseAll" => {
                state.collapsed = history
                    .report(key)
                    .ok_or(EMPTY)?
                    .rows(&self.root, state.sort, &HashSet::new(), &HashSet::new())
                    .into_iter()
                    .filter(|r| r.folder)
                    .map(|r| r.path)
                    .collect();
                state.expanded.clear();
                state.start = 0;
            }
            _ => {
                let i = parse_row(cmd, state.epoch)?;
                match cmd.split_once(':').ok_or(STALE)?.0 {
                    "testing.coverage.page" if i < state.rows.len() && i % PAGE_SIZE == 0 => {
                        state.start = i
                    }
                    "testing.coverage.toggle" => {
                        let row = state.rows.get(i).filter(|r| r.expandable).ok_or(STALE)?;
                        toggle(
                            if row.folder {
                                &mut state.collapsed
                            } else {
                                &mut state.expanded
                            },
                            &row.path,
                        );
                    }
                    "testing.coverage.open" => {
                        let row = state.rows.get(i).filter(|r| !r.folder).ok_or(STALE)?;
                        let path = row.path.clone();
                        let line = row.line;
                        let file = self.coverage_file(&path)?;
                        let target = line
                            .or_else(|| file.missed(0, true))
                            .or_else(|| file.lines.keys().next().copied());
                        return self.open(path, target.map(|n| (n, 1)));
                    }
                    "testing.coverage.sort" => {
                        state.sort = *[Sort::Location, Sort::Name, Sort::Coverage]
                            .get(i)
                            .ok_or(STALE)?;
                        state.start = 0;
                    }
                    kind @ ("testing.coverage.filter" | "testing.coverage.target") => {
                        let scope = match i.checked_sub(1) {
                            None => CoverageScope::All,
                            Some(index) if kind == "testing.coverage.target" => {
                                CoverageScope::Step(index)
                            }
                            Some(index) => CoverageScope::Case(index),
                        };
                        history.select_coverage(Some(CoverageKey { scope, ..key }))?;
                        self.result_rows();
                    }
                    _ => return Err(STALE.into()),
                }
            }
        }
        self.rebuild_coverage();
        Ok(())
    }
}
