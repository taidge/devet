//! Problems keeps selection separate from the editor caret. A generation
//! binds each button to one filtered list, even during a background refresh.
use super::*;
use crate::language::{Diagnostic, Location};
use crate::problems::{self, Filter, Issue, Row, View};

#[path = "marker_navigation.rs"]
mod navigation;

const PAGE: usize = 500;

#[derive(Default)]
pub(super) struct Panel {
    rows: Vec<Issue>,
    navigation: navigation::Navigation,
    view: View,
    collapsed: HashSet<PathBuf>,
    expanded: HashSet<usize>,
    pub(super) filter: Filter,
    file: Option<PathBuf>,
    epoch: u64,
    selected: usize,
    pub(super) task_marks: HashMap<PathBuf, Vec<Diagnostic>>,
}

fn describe(root: &Path, at: &Location, source: &str) -> String {
    let path = relative(root, &at.path);
    format!("{source}  {path}:{}:{}", at.line, at.column)
        .trim()
        .to_owned()
}

fn label(message: &str) -> String {
    message
        .lines()
        .next()
        .unwrap_or("Diagnostic")
        .chars()
        .take(240)
        .collect()
}

impl Panel {
    pub(super) fn new(by_position: bool) -> Self {
        Self {
            filter: Filter {
                by_position,
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn key(&self) -> Option<(&Path, Option<&Issue>, usize)> {
        match self.view.rows.get(self.selected)? {
            Row::Group(p, _) => Some((p, None, 0)),
            Row::Marker(i) => Some((&self.rows[*i].at.path, Some(&self.rows[*i]), 0)),
            Row::Related(i, k) => Some((&self.rows[*i].at.path, Some(&self.rows[*i]), k + 1)),
        }
    }

    fn item(&self, root: &Path, index: usize, row: &Row) -> (Item, String) {
        let mut item = Item {
            label: String::new(),
            detail: String::new(),
            icon: String::new(),
            depth: 0,
            action: Action::Problem(self.epoch, index, "open"),
            active: index == self.selected,
        };
        let body = match *row {
            Row::Group(ref path, count) => {
                item.label = name(path);
                item.detail = format!("{}  ·  {count}", relative(root, path));
                item.icon = if self.collapsed.contains(path) {
                    "group-closed"
                } else {
                    "group-open"
                }
                .into();
                String::new()
            }
            Row::Marker(i) => {
                let d = &self.rows[i];
                item.label = label(&d.message);
                item.icon = match d.severity {
                    1 => "error",
                    2 => "warning",
                    _ => "info",
                }
                .into();
                item.depth = usize::from(!self.filter.table);
                item.detail = describe(root, &d.at, format!("{} {}", d.source, d.code).trim());
                if !d.related.is_empty() {
                    item.detail
                        .push_str(&format!("  ·  {} related", d.related.len()))
                }
                if item.active {
                    format!("{}\n{}", item.detail, d.message)
                } else {
                    String::new()
                }
            }
            Row::Related(i, j) => {
                let (at, message) = &self.rows[i].related[j];
                item.label = label(message);
                item.icon = "related".into();
                item.depth = if self.filter.table { 1 } else { 2 };
                item.detail = describe(root, at, "Related");
                if item.active {
                    format!("{}\n{message}", item.detail)
                } else {
                    String::new()
                }
            }
        };
        (item, body)
    }
}

impl App {
    pub(super) fn reset_problem_panel(&mut self) {
        self.close_marker();
        self.problems = Panel {
            epoch: self.problems.epoch.wrapping_add(1),
            ..Panel::new(self.editor_options.problem_position)
        };
        self.refresh_problems()
    }

    pub(super) fn refresh_problems(&mut self) {
        self.outline.markers_changed = true;
        let mut issues = self.reported_issues().to_vec();
        let state = &mut self.problems;
        state.task_marks.clear();
        for p in &self.jobs.problems {
            issues.push(Issue {
                at: Location {
                    path: p.path.clone(),
                    line: p.line,
                    column: p.column,
                },
                end: (p.line, p.column.saturating_add(1)),
                message: p.message.clone(),
                severity: p.severity,
                source: "Task".into(),
                code: String::new(),
                related: vec![],
            });
            state
                .task_marks
                .entry(p.path.clone())
                .or_default()
                .push(Diagnostic {
                    line: p.line,
                    column: p.column,
                    end_line: p.line,
                    end_column: p.column.saturating_add(1),
                    severity: p.severity,
                    message: p.message.clone(),
                    source: "Task".into(),
                });
        }
        let errors = issues.iter().filter(|d| d.severity == 1).count();
        let warnings = issues.iter().filter(|d| d.severity == 2).count();
        set(
            self.ui.tools.count,
            format!("{errors} errors   {warnings} warnings"),
        );
        if issues != state.rows {
            let old = state.key().map(|(p, d, k)| (p.to_owned(), d.cloned(), k));
            state.expanded.clear();
            state.rows = issues;
            state
                .collapsed
                .retain(|p| state.rows.iter().any(|issue| &issue.at.path == p));
            let new = old.and_then(|(path, issue, k)| {
                if let Some(d) = issue {
                    let i = state.rows.iter().position(|x| *x == d)?;
                    Some(if k > 0 {
                        state.expanded.insert(i);
                        Row::Related(i, k - 1)
                    } else {
                        Row::Marker(i)
                    })
                } else {
                    Some(Row::Group(path, 0))
                }
            });
            self.filter_problems(new, false)
        } else {
            self.publish_problems(false)
        }
        self.mark_problems(self.ui.viewport, self.tabs.active);
        self.mark_problems(self.ui.peer, self.panes.other);
    }

    pub(super) fn mark_problems(&self, view: viewport::Viewport, id: Option<u64>) {
        let Some(path) = id
            .and_then(|id| self.tabs.docs.iter().find(|d| d.id == id))
            .and_then(|d| d.path.as_ref())
        else {
            view.mark(&[]);
            return;
        };
        let issues = self
            .services
            .issues
            .get(path)
            .map(Vec::as_slice)
            .unwrap_or_default();
        self.mark_with_tasks(view, path, issues);
    }

    pub(super) fn mark_with_tasks(
        &self,
        view: viewport::Viewport,
        path: &Path,
        issues: &[Diagnostic],
    ) {
        if let Some(tasks) = self.problems.task_marks.get(path) {
            let mut both = issues.to_vec();
            both.extend_from_slice(tasks);
            both.sort_by_key(|d| (d.line, d.column, d.severity));
            view.mark(&both)
        } else {
            view.mark(issues)
        }
    }

    pub(super) fn sync_problem_file(&mut self) {
        if self.problems.filter.active_file
            && self.tabs.current().and_then(|d| d.path.as_ref()) != self.problems.file.as_ref()
        {
            self.filter_problems(None, true)
        }
    }

    pub(super) fn filter_problems(&mut self, keep: Option<Row>, scroll: bool) {
        let p = &mut self.problems;
        p.epoch = p.epoch.wrapping_add(1);
        p.file = self.tabs.current().and_then(|d| d.path.clone());
        p.view = problems::build(
            &p.rows,
            &self.root,
            p.file.as_deref(),
            &p.filter,
            &p.collapsed,
            &p.expanded,
        );
        p.selected = keep
            .and_then(|row| {
                p.view.rows.iter().position(|r| match (r, &row) {
                    (Row::Group(a, _), Row::Group(b, _)) => a == b,
                    _ => *r == row,
                })
            })
            .or_else(|| p.view.rows.iter().position(|r| matches!(r, Row::Marker(_))))
            .unwrap_or_default();
        self.publish_problems(scroll);
        self.reconcile_marker();
    }

    fn publish_problems(&self, scroll: bool) {
        let p = &self.problems;
        let ui = self.ui.tools.problems;
        let mut rows = Vec::new();
        let mut detail = String::new();
        let start = p.selected / PAGE * PAGE;
        let end = (start + PAGE).min(p.view.rows.len());
        let page = |index, icon: &str, title: &str| Item {
            label: title.into(),
            icon: icon.into(),
            detail: String::new(),
            depth: 0,
            active: false,
            action: Action::Problem(p.epoch, index, "page"),
        };
        if start > 0 {
            rows.push(page(start - 1, "prev", "Previous page"))
        }
        for i in start..end {
            let (item, text) = p.item(&self.root, i, &p.view.rows[i]);
            if item.active {
                detail = text
            }
            rows.push(item);
        }
        if end < p.view.rows.len() {
            rows.push(page(end, "next", "Next page"))
        }
        set(ui.rows, rows);
        set(ui.options, p.filter.clone());
        set(ui.query, p.filter.query.clone());
        set(
            ui.count,
            format!("{} / {}", p.view.matched.len(), p.rows.len()),
        );
        set(
            ui.empty,
            if p.rows.is_empty() {
                "No problems reported."
            } else if p.filter.active_file && p.file.is_none() {
                "Open a file or turn off Active file."
            } else {
                "No matching problems. Clear filters to show all."
            }
            .into(),
        );
        set(ui.detail, detail);
        if scroll {
            ui.scroll(&self.scope, p.selected - start + usize::from(start > 0))
        }
    }
    pub(super) fn prepare_problem_panel(&mut self) {
        self.sync_problem_file();
        self.publish_problems(true);
    }

    pub(super) fn problem_filter_changed(&mut self) {
        let text = self.ui.tools.problems.query.get_untracked();
        if text == self.problems.filter.query {
            return;
        }
        self.problems.filter.query = text;
        self.filter_problems(None, true)
    }

    pub(super) fn problem_row(
        &mut self,
        epoch: u64,
        index: usize,
        cmd: &str,
    ) -> Result<(), String> {
        let p = &mut self.problems;
        if p.epoch != epoch {
            return Err("Problems changed. Select a current row".into());
        }
        let row = p
            .view
            .rows
            .get(index)
            .cloned()
            .ok_or("No problem selected")?;
        p.selected = index;
        if cmd == "page" {
            self.publish_problems(true);
            self.focus(Focus::Problems);
            return Ok(());
        }
        if let Row::Group(path, _) = &row {
            let fold = cmd == "fold" || cmd != "expand" && !p.collapsed.contains(path);
            if fold {
                p.collapsed.insert(path.clone());
            } else {
                p.collapsed.remove(path);
            }
            self.filter_problems(Some(row), true);
            self.focus(Focus::Problems);
            return Ok(());
        }
        let (marker, at) = match row {
            Row::Marker(i) => (i, p.rows[i].at.clone()),
            Row::Related(i, j) => (i, p.rows[i].related[j].0.clone()),
            _ => unreachable!(),
        };
        if cmd == "peek" && matches!(row, Row::Marker(_)) {
            return self.preview_problem(marker);
        }
        if matches!(cmd, "details" | "fold" | "expand") {
            let expanded = p.expanded.contains(&marker);
            if matches!(row, Row::Related(..)) && cmd == "details" {
                self.publish_problems(true)
            } else if cmd == "fold" && !expanded && !p.filter.table {
                let path = p.rows[marker].at.path.clone();
                p.collapsed.insert(path.clone());
                self.filter_problems(Some(Row::Group(path, 0)), true);
            } else {
                if cmd == "fold" || expanded && cmd == "details" {
                    p.expanded.remove(&marker);
                } else {
                    p.expanded.insert(marker);
                }
                self.filter_problems(Some(Row::Marker(marker)), true);
            }
            self.focus(Focus::Problems);
            return Ok(());
        }
        if cmd == "side" && self.tabs.active.is_some() {
            if self.panes.other.is_none() {
                self.pane_command("split");
            } else {
                self.focus_pane(!self.panes.right);
            }
        }
        self.publish_problems(true);
        let path = at.path.clone();
        self.navigate(at);
        if cmd == "fix"
            && self
                .tabs
                .current()
                .is_some_and(|doc| doc.path.as_ref() == Some(&path))
        {
            self.cmd("codeActions")?;
        }
        Ok(())
    }

    pub(super) fn problem_command(&mut self, cmd: &str) -> Result<(), String> {
        if self.ui.tools.panel_kind.get_untracked() != "problems" || cmd == "problemFocus" {
            self.panel_command("showProblems")?;
        }
        let p = &mut self.problems;
        let selected = p.view.rows.get(p.selected).cloned();
        let f = &mut p.filter;
        match cmd {
            "problemFocus" => return Ok(()),
            "problemRefresh" => {
                self.pull_reports(None, true);
                self.focus(Focus::Problems);
                return Ok(());
            }
            "problemEscape" if f.query.is_empty() => {
                self.focus(Focus::Code);
                self.render(false);
                return Ok(());
            }
            "problemEscape" => f.query.clear(),
            "problemActive" => f.active_file = !f.active_file,
            "problemSort" => f.by_position = !f.by_position,
            "problemTable" => f.table = !f.table,
            "problemErrors" => f.errors = !f.errors,
            "problemWarnings" => f.warnings = !f.warnings,
            "problemInfo" => f.info = !f.info,
            "problemClear" => {
                *f = Filter {
                    table: f.table,
                    by_position: f.by_position,
                    ..Filter::default()
                };
                p.collapsed.clear();
                p.expanded.clear();
            }
            "problemCollapse" => {
                f.table = false;
                let files: HashSet<_> = p
                    .view
                    .matched
                    .iter()
                    .map(|&i| p.rows[i].at.path.clone())
                    .collect();
                if files.is_subset(&p.collapsed) {
                    p.collapsed.clear()
                } else {
                    p.collapsed.extend(files);
                    p.expanded.clear();
                }
            }
            "problemUp" | "problemDown" | "problemFirst" | "problemLast" | "problemPageDown"
            | "problemPageUp" => {
                let delta = match cmd {
                    "problemUp" => -1,
                    "problemDown" => 1,
                    "problemPageUp" => -6,
                    "problemPageDown" => 6,
                    "problemFirst" => isize::MIN,
                    _ => isize::MAX,
                };
                p.selected = problems::step(p.view.rows.len(), p.selected, delta);
                self.publish_problems(true);
                return Ok(());
            }
            "problemOpen" | "problemSide" | "problemFix" | "problemFold" | "problemExpand"
            | "problemPreview" => {
                let command = match cmd {
                    "problemSide" => "side",
                    "problemPreview" => "peek",
                    "problemFix" => "fix",
                    "problemFold" => "fold",
                    "problemExpand" => "expand",
                    _ => "open",
                };
                let (epoch, index) = (p.epoch, p.selected);
                return self.problem_row(epoch, index, command);
            }
            _ => return Err("Unknown Problems command".into()),
        }
        self.filter_problems(selected, true);
        self.focus(Focus::Problems);
        Ok(())
    }
}
