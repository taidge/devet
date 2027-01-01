//! The browser shares the serial SCM worker with changes and the graph.
//! A repository switch keeps expansion and query state, never live actions.
use super::*;
use git::artifacts::{Catalog, Movement, Tree};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Browser {
    pub(super) trees: BTreeMap<PathBuf, Tree>,
    pub(super) pending: bool,
    pub(super) history: Option<u64>,
    pub(super) switch: Option<(u64, u64)>,
    pub(super) reveal: Option<String>,
    ready: bool,
    on_load: Option<&'static str>,
}

impl App {
    pub(super) fn hide_artifacts(&mut self) {
        let ui = self.ui.scm.artifacts;
        set(ui.open, false);
        self.invalidate_artifacts();
        if self.focus == Focus::Refs {
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Code
            });
        }
    }

    pub(super) fn invalidate_artifacts(&mut self) {
        let ui = self.ui.scm.artifacts;
        self.scm.refs.pending = false;
        self.scm.refs.history = None;
        self.scm.refs.reveal = None;
        self.scm.refs.ready = false;
        self.scm.refs.on_load = None;
        set(ui.epoch, ui.epoch.get_untracked().wrapping_add(1));
        set(ui.rows, vec![]);
        set(ui.message, "Reading branches and tags…".into());
        let query = self
            .scm
            .catalog
            .selected()
            .and_then(|root| self.scm.refs.trees.get(root))
            .map(|t| t.query().to_owned())
            .unwrap_or_default();
        set(ui.query, query);
    }

    pub(super) fn request_artifacts(&mut self) {
        if self.ui.scm.artifacts.open.get_untracked() {
            self.scm.refs.pending = true;
            self.scm.refs.ready = false;
        }
    }

    pub(super) fn artifact_error(&mut self, reason: &str) {
        if self.ui.scm.artifacts.open.get_untracked() {
            self.invalidate_artifacts();
            set(self.ui.scm.artifacts.message, reason.to_owned());
        }
    }

    pub(super) fn artifacts_ready(&mut self, catalog: Catalog) {
        let ui = self.ui.scm.artifacts;
        if !ui.open.get_untracked() || self.scm.refresh || self.scm.rescan {
            return;
        }
        let Some(root) = self.scm.catalog.selected() else {
            return;
        };
        let tree = self.scm.refs.trees.entry(root.to_owned()).or_default();
        tree.replace(catalog);
        tree.filter(&ui.query.get_untracked());
        match (self.scm.refs.on_load.take(), self.scm.refs.reveal.take()) {
            (Some("reveal"), _) => tree.reveal_current(),
            (Some("collapse"), _) => tree.collapse_all(),
            (None, Some(id)) => tree.reveal_ref(&id),
            _ => {}
        }
        self.scm.refs.ready = true;
        set(ui.epoch, ui.epoch.get_untracked().wrapping_add(1));
        self.paint_artifacts();
    }

    fn paint_artifacts(&self) {
        let Some(tree) = self
            .scm
            .catalog
            .selected()
            .and_then(|root| self.scm.refs.trees.get(root))
        else {
            return;
        };
        let ui = self.ui.scm.artifacts;
        set(ui.query, tree.query().to_owned());
        let msg = if !tree.rows().is_empty() {
            ""
        } else if tree.query().is_empty() {
            "No branches or tags yet"
        } else {
            "No matching branches or tags"
        };
        set(ui.message, msg.into());
        set(ui.rows, tree.rows().to_vec());
        ui.scroll(&self.scope);
    }

    pub(in crate::app) fn artifact_command(&mut self, cmd: &str) -> Result<(), String> {
        let ui = self.ui.scm.artifacts;
        let open = ui.open.get_untracked();
        let intent = match cmd {
            "gitRefsReveal" => Some("reveal"),
            "gitRefsCollapse" => Some("collapse"),
            _ => None,
        };
        if cmd == "gitRefs" || intent.is_some() {
            self.panel = "scm";
            if !open {
                self.changes_view();
                set(ui.open, true);
            }
            self.layout();
            self.focus(Focus::Refs);
            if !open || !self.scm.refs.ready {
                self.scm.refs.on_load = intent;
                return if open && self.scm.busy {
                    Ok(())
                } else {
                    self.scm_cmd("gitRefresh")
                };
            }
            if cmd == "gitRefs" {
                return Ok(());
            }
        }
        if !open {
            return Ok(());
        }
        if cmd == "gitRefsClose" || (cmd == "gitRefsEscape" && ui.query.get_untracked().is_empty())
        {
            self.changes_view();
            self.focus(if self.diff_open() {
                Focus::Diff
            } else {
                Focus::Commit
            });
            return Ok(());
        }
        if cmd == "gitRefsEscape" {
            set(ui.query, String::new());
        }
        if !self.scm.refs.ready {
            return Ok(());
        }
        let root = self.scm.catalog.selected().ok_or("No Git repository")?;
        let tree = self
            .scm
            .refs
            .trees
            .get_mut(root)
            .ok_or("Refresh branches and tags")?;
        match cmd {
            "gitRefsEscape" | "gitRefsFilter" => tree.filter(&ui.query.get_untracked()),
            "gitRefsReveal" => tree.reveal_current(),
            "gitRefsCollapse" => tree.collapse_all(),
            "gitRefsOpen" | "gitRefsSwitch" => {
                let Some(id) = tree.selected().map(|row| row.id.clone()) else {
                    return Ok(());
                };
                let verb = if cmd == "gitRefsSwitch" {
                    "switch"
                } else {
                    "open"
                };
                return self.artifact_row(ui.epoch.get_untracked(), &id, verb);
            }
            _ => tree.navigate(match cmd {
                "gitRefsUp" => Movement::Up,
                "gitRefsDown" => Movement::Down,
                "gitRefsLeft" => Movement::Left,
                "gitRefsRight" => Movement::Right,
                "gitRefsFirst" => Movement::Home,
                "gitRefsLast" => Movement::End,
                "gitRefsPageUp" => Movement::PageUp,
                "gitRefsPageDown" => Movement::PageDown,
                _ => return Err("Unknown branch navigation command".into()),
            }),
        }
        self.paint_artifacts();
        Ok(())
    }

    pub(in crate::app) fn artifact_row(
        &mut self,
        epoch: u64,
        id: &str,
        verb: &str,
    ) -> Result<(), String> {
        let ui = self.ui.scm.artifacts;
        if self.panel != "scm"
            || !ui.open.get_untracked()
            || ui.epoch.get_untracked() != epoch
            || !self.scm.refs.ready
            || !self.ui.palette.get_untracked().is_empty()
        {
            return Err("Branch list changed. Select the row again.".into());
        }
        let root = self.repository()?.root.clone();
        let tree = self
            .scm
            .refs
            .trees
            .get_mut(&root)
            .ok_or("Refresh branches and tags")?;
        if !tree.select(id) {
            return Err("This reference is no longer visible".into());
        }
        let artifact = tree.artifact(id).cloned();
        if verb == "open" && artifact.is_none() {
            tree.toggle(id);
        }
        self.paint_artifacts();
        self.focus(Focus::Refs);
        match (verb, artifact) {
            ("select", _) | ("open", None) => Ok(()),
            (
                "gitBranchFrom"
                | "gitCheckoutDetached"
                | "gitMerge"
                | "gitRebase"
                | "gitCherryPick"
                | "gitCreateTag"
                | "gitRenameBranch"
                | "gitDeleteTag",
                Some(item),
            ) => match (verb, item.reference.kind) {
                ("gitRenameBranch", RefKind::Local)
                | ("gitDeleteTag", RefKind::Tag)
                | (
                    "gitBranchFrom"
                    | "gitCheckoutDetached"
                    | "gitCreateTag"
                    | "gitMerge"
                    | "gitRebase"
                    | "gitCherryPick",
                    _,
                ) => self.start_ref_edit(verb, git::RefSource::Reference(item.reference)),
                _ => Err("Choose a local branch to rename or a local tag to delete".into()),
            },
            ("open", Some(item)) => {
                self.start_git(Job::History(Read::Pinned {
                    head: self.repository()?.head.clone(),
                    reference: item.reference,
                }))?;
                self.scm.refs.history = Some(self.scm.id);
                Ok(())
            }
            ("switch", Some(item)) if !item.current => {
                if self.files.busy {
                    return Err("Wait for the file operation to finish".into());
                }
                self.plan_git(Request::Switch(
                    item.branch.ok_or("Select a branch to switch")?,
                ))?;
                self.scm.refs.switch = Some((self.scm.id, epoch));
                Ok(())
            }
            _ => Err("Select a different local or remote branch to switch".into()),
        }
    }

    pub(super) fn artifact_history(
        &mut self,
        id: u64,
        head: &str,
        reference: &Reference,
        data: Data,
    ) {
        if self.scm.refs.history != Some(id) || self.panel != "scm" {
            return;
        }
        self.hide_artifacts();
        self.scm.filter = Filter::Selected(vec![reference.id.clone()]);
        self.scm.history = Some(History {
            view_id: id * 2,
            head: head.to_owned(),
            ..Default::default()
        });
        set(self.ui.scm.history, true);
        self.history_result(data);
    }
}
