//! Stable source keys follow their existing line anchors across edits and
//! file moves. The adapter's process-local breakpoint ids never go to disk.
use super::breakpoint_policy::Configuration;
use super::*;
use std::collections::{BTreeMap, BTreeSet};

type Location = (PathBuf, usize, Option<usize>);
const STALE: &str = "Breakpoint selection changed. Choose a trigger again.";

// A deleted anchor, a merged line or an invalid saved chain must not cause
// a waiting breakpoint to start stopping unconditionally.
pub(super) fn reconcile(settings: &mut dap::PointSettings) {
    let mut seen = BTreeSet::new();
    let mut duplicate = BTreeSet::new();
    let mut candidates = BTreeSet::new();
    let mut parents = BTreeMap::new();
    for point in settings.all() {
        let id = point.point_id;
        if id == 0 {
            continue;
        }
        if !seen.insert(id) {
            duplicate.insert(id);
        }
        if point.log_message.is_empty() {
            candidates.insert(id);
        }
        if let Some(parent) = point.triggered_by {
            parents.insert(id, parent);
        }
    }
    // Walk each chain only once. Avoid recursion on untrusted session files.
    let mut done = BTreeSet::new();
    let mut cycles = BTreeSet::new();
    for &start in parents.keys() {
        let mut here = start;
        let mut chain = Vec::new();
        while let Some(&parent) = parents.get(&here) {
            if !done.insert(here) {
                if let Some(i) = chain.iter().position(|&id| id == here) {
                    cycles.extend(chain[i..].iter().copied());
                }
                break;
            }
            chain.push(here);
            here = parent;
        }
    }
    for point in settings.all_mut() {
        if duplicate.contains(&point.point_id) {
            point.point_id = 0;
        }
        if let Some(parent) = point.triggered_by
            && (point.point_id == 0
                || cycles.contains(&point.point_id)
                || !candidates.contains(&parent)
                || duplicate.contains(&parent)
                || !point.condition.is_empty()
                || !point.hit_condition.is_empty()
                || !point.log_message.is_empty())
        {
            point.triggered_by = None;
            point.disabled = true;
        }
    }
}

impl Debugger {
    pub(super) fn restore_triggers(&mut self) {
        reconcile(&mut self.settings);
        self.last_point_id = self
            .settings
            .all()
            .map(|o| o.point_id)
            .max()
            .unwrap_or_default();
        self.point_epoch += 1;
        self.state.triggered.clear();
    }

    // Exclude the target and all of its descendants from the picker, even
    // when a dependency is disabled or waiting for another file.
    fn descendants(&self, id: u64) -> BTreeSet<u64> {
        let mut result = BTreeSet::new();
        if id == 0 {
            return result;
        }
        let mut children = BTreeMap::<u64, Vec<u64>>::new();
        for point in self.settings.all() {
            if let Some(parent) = point.triggered_by {
                children.entry(parent).or_default().push(point.point_id);
            }
        }
        let mut work = vec![id];
        while let Some(id) = work.pop() {
            if result.insert(id)
                && let Some(children) = children.get(&id)
            {
                work.extend(children);
            }
        }
        result
    }

    pub(super) fn source_path(&self, path: PathBuf) -> PathBuf {
        self.points
            .keys()
            .chain(self.settings.inline.keys())
            .find(|p| same_path(p, &path))
            .cloned()
            .unwrap_or(path)
    }
}

fn allocate(id: &mut u64, last: &mut u64) -> Result<(), String> {
    if *id == 0 {
        *last = last
            .checked_add(1)
            .ok_or("No source breakpoint IDs available")?;
        *id = *last;
    }
    Ok(())
}

pub(super) struct Picker {
    serial: u64,
    token: u64,
    epoch: u64,
    doc: u64,
    revision: u64,
    target: Location,
    choices: Vec<Choice>,
}

struct Choice {
    location: Option<Location>,
    current: bool,
    disabled: bool,
}

impl Picker {
    pub(super) fn rows(&self, value: &str, root: &Path) -> Vec<Item> {
        let query = value.to_lowercase();
        let words = query.split_whitespace().collect::<Vec<_>>();
        let target = format!(
            "{}:{}",
            name(&self.target.0),
            inline::label(self.target.1, self.target.2)
        );
        self.choices
            .iter()
            .enumerate()
            .filter_map(|(index, c)| {
                let (label, detail) = match &c.location {
                    None => (
                        "Remove trigger".to_owned(),
                        format!("Keep {target} as a regular breakpoint"),
                    ),
                    Some((path, line, column)) => {
                        let file = path.strip_prefix(root).unwrap_or(path);
                        let state = match (c.current, c.disabled) {
                            (true, true) => "Current · Disabled · ",
                            (true, false) => "Current · ",
                            (false, true) => "Disabled · ",
                            _ => "",
                        };
                        (
                            format!("{}:{}", file.display(), inline::label(*line, *column))
                                .replace(char::is_control, " "),
                            format!("{state}Trigger {target}"),
                        )
                    }
                };
                let key = label.to_lowercase();
                words.iter().all(|word| key.contains(word)).then_some(Item {
                    label,
                    detail,
                    action: Action::TriggerPoint(self.token, index),
                    depth: 0,
                    active: false,
                    icon: "debug".into(),
                })
            })
            .collect()
    }
}

impl App {
    pub(super) fn trigger_prompt(
        &mut self,
        path: PathBuf,
        line: usize,
        column: Option<usize>,
        doc: u64,
        revision: u64,
    ) -> Result<(), String> {
        let path = self.debug.source_path(path);
        let options = self
            .debug
            .source_options(&path, line, column)
            .unwrap_or_default();
        let blocked = self.debug.descendants(options.point_id);
        let mut choices = Vec::new();
        if options.triggered_by.is_some() {
            choices.push(Choice {
                location: None,
                current: false,
                disabled: false,
            });
        }
        for (file, n, c, option) in self.debug.settings.positions(&self.debug.points) {
            if path == *file && n == line && c == column {
                continue;
            }
            let point = option.cloned().unwrap_or_default();
            if !point.log_message.is_empty() || blocked.contains(&point.point_id) {
                continue;
            }
            choices.push(Choice {
                location: Some((file.clone(), n, c)),
                current: options.triggered_by == Some(point.point_id),
                disabled: point.disabled,
            });
        }
        choices.sort_by(|a, b| a.location.cmp(&b.location));
        if choices.is_empty() {
            return Err(
                "Set another source breakpoint first. A logpoint cannot trigger a stop.".into(),
            );
        }
        let picker = Picker {
            serial: self.debug.serial,
            token: self.gutter.next_id(),
            epoch: self.debug.point_epoch,
            doc,
            revision,
            target: (path, line, column),
            choices,
        };
        self.debug_prompt("debugTrigger", String::new(), Prompt::Trigger(picker));
        Ok(())
    }

    pub(in crate::app) fn choose_trigger(
        &mut self,
        token: u64,
        index: usize,
    ) -> Result<(), String> {
        let Some(Prompt::Trigger(p)) = &self.debug.prompt else {
            return Err(STALE.into());
        };
        if self.ui.palette.get_untracked() != "debugTrigger"
            || token != p.token
            || p.serial != self.debug.serial
            || p.epoch != self.debug.point_epoch
            || !self.tabs.docs.iter().any(|d| {
                d.id == p.doc
                    && d.revision == p.revision
                    && d.path
                        .as_ref()
                        .is_some_and(|path| same_path(path, &p.target.0))
            })
            || !p
                .rows(self.ui.filter.get_untracked().trim(), &self.root)
                .iter()
                .any(|item| item.action == Action::TriggerPoint(token, index))
        {
            return Err(STALE.into());
        }
        let source = p.choices.get(index).ok_or(STALE)?.location.clone();
        let (path, line, column) = p.target.clone();
        self.set_source_trigger(path, line, column, source)?;
        self.debug.prompt = None;
        set(self.ui.palette, String::new());
        set(self.ui.choices, vec![]);
        self.focus(Focus::Code);
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn set_trigger(
        &mut self,
        path: PathBuf,
        line: usize,
        source: Option<(PathBuf, usize)>,
    ) -> Result<(), String> {
        self.set_source_trigger(path, line, None, source.map(|(p, n)| (p, n, None)))
    }

    pub(super) fn set_source_trigger(
        &mut self,
        path: PathBuf,
        line: usize,
        column: Option<usize>,
        source: Option<Location>,
    ) -> Result<(), String> {
        if line == 0 || column == Some(0) {
            return Err("Select a source line first".into());
        }
        let path = self.debug.source_path(path);
        let mut options = self
            .debug
            .source_options(&path, line, column)
            .unwrap_or_default();
        let mut next = Configuration::from(&self.debug);
        let mut last = self.debug.last_point_id;
        let position = inline::label(line, column);
        let message = if let Some((source, n, c)) = source {
            let source = self.debug.source_path(source);
            let mut parent = self.debug.source_options(&source, n, c).ok_or(STALE)?;
            if (source == path && n == line && c == column)
                || self
                    .debug
                    .descendants(options.point_id)
                    .contains(&parent.point_id)
            {
                return Err("A breakpoint cannot trigger itself or create a cycle".into());
            }
            if !parent.log_message.is_empty() {
                return Err("Logpoints cannot trigger breakpoints".into());
            }
            allocate(&mut parent.point_id, &mut last)?;
            allocate(&mut options.point_id, &mut last)?;
            options.triggered_by = Some(parent.point_id);
            options.condition.clear();
            options.hit_condition.clear();
            options.log_message.clear();
            next.put(&source, n, c, parent);
            format!(
                "{}:{position} waits for {}:{}",
                name(&path),
                name(&source),
                inline::label(n, c)
            )
        } else {
            if options.triggered_by.take().is_none() {
                return Err(STALE.into());
            }
            format!("Removed trigger from {}:{position}", name(&path))
        };
        next.put(&path, line, column, options);
        self.commit_breakpoints(next, None)?;
        self.debug.last_point_id = last;
        self.status(message);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_saved_edges_are_disarmed_without_affecting_other_chains() {
        let path = PathBuf::from("sample.rs");
        let mut settings = dap::PointSettings::new();
        for (line, id, parent) in [
            (1, 5, None),
            (2, 5, None),
            (3, 6, Some(5)),
            (4, 7, Some(8)),
            (5, 8, Some(7)),
            (6, 9, Some(99)),
            (7, 10, Some(10)),
            (8, 11, None),
            (9, 12, Some(11)),
            (10, 0, Some(11)),
            (11, 13, Some(12)),
        ] {
            store_options(
                &mut settings,
                &path,
                line,
                PointOptions {
                    point_id: id,
                    triggered_by: parent,
                    ..Default::default()
                },
            );
        }
        reconcile(&mut settings);
        let rows = &settings.lines[&path];
        for n in [1, 2] {
            assert_eq!(rows[&n].point_id, 0);
        }
        for n in [3, 4, 5, 6, 7, 10] {
            assert!(rows[&n].disabled && rows[&n].triggered_by.is_none());
        }
        assert_eq!(rows[&9].triggered_by, Some(11));
        assert_eq!(rows[&11].triggered_by, Some(12));
        let before = settings.clone();
        reconcile(&mut settings);
        assert_eq!(settings, before);
    }

    #[test]
    fn choosing_from_other_pane_preserves_selection_and_renamed_prerequisite() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        let left = root.join("first.rs");
        let right = root.join("second.rs");
        for file in [&left, &right] {
            std::fs::write(file, "fn test() {\n    run();\n}\n").unwrap();
        }
        app.open(left.clone(), Some((1, 1))).unwrap();
        app.active().unwrap().1.set_head(2, true);
        app.cmd("split").unwrap();
        app.open(right.clone(), Some((2, 1))).unwrap();
        app.cmd("debugBreak").unwrap();
        let menu = app.open_gutter(true, 2, 15., 44.).unwrap();
        app.act(Action::Gutter(menu, GutterAction::Trigger))
            .unwrap();
        app.act(Action::Cmd("choose".into())).unwrap();
        assert_eq!(app.tabs.current().unwrap().path.as_ref(), Some(&right));
        let (doc, ed) = app.peer_editor().unwrap();
        assert_eq!(ed.selected(doc), "fn");
        let by = app.debug.options(&left, 2).triggered_by.unwrap();
        assert_eq!(app.debug.options(&right, 2).point_id, by);
        let renamed = root.join("renamed.rs");
        app.move_points(&right, &renamed);
        assert_eq!(app.debug.options(&renamed, 2).point_id, by);
        assert_eq!(app.debug.options(&left, 2).triggered_by, Some(by));
        assert!(app.source_run_target(&left, 2, None).is_ok());
        app.relocate_points(&renamed, None);
        let orphan = app.debug.options(&left, 2);
        assert!(orphan.disabled && orphan.triggered_by.is_none());
    }
}
