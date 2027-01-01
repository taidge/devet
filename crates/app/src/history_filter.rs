//! History reads operate on a snapshot of the refs. The picker owns a draft
//! until Apply, so clearing a query or cancelling cannot mutate the graph.
use super::*;
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

const PICKER: &str = "gitHistoryRefs";

pub(super) struct Picker {
    pub(super) ticket: u64,
    draft: Filter,
    refs: Option<Vec<Reference>>,
}

pub(super) fn label(filter: &Filter) -> String {
    match filter {
        Filter::All => "All refs".into(),
        Filter::Current => "Current".into(),
        Filter::Selected(ids) if ids.len() == 1 => {
            let id = &ids[0];
            let (prefix, short) = if let Some(tag) = id.strip_prefix("refs/tags/") {
                ("#", tag)
            } else if let Some(branch) = id.strip_prefix("refs/remotes/") {
                ("@", branch)
            } else {
                ("", id.strip_prefix("refs/heads/").unwrap_or(id))
            };
            let mut title = prefix.to_owned();
            for g in short.graphemes(true) {
                if title.width() + g.width() > 11 {
                    title.push('…');
                    break;
                }
                title.push_str(g);
            }
            title
        }
        Filter::Selected(ids) => format!("{} refs", ids.len()),
    }
}

fn resolve(current: &Filter, refs: &[Reference]) -> Filter {
    let Filter::Selected(ids) = current else {
        return current.clone();
    };
    let valid: HashSet<_> = refs.iter().map(|r| r.id.as_str()).collect();
    let mut kept = ids
        .iter()
        .filter(|id| valid.contains(id.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    kept.sort();
    kept.dedup();
    if kept.is_empty() {
        Filter::Current
    } else {
        Filter::Selected(kept)
    }
}

/// Keep unrelated namespaces and similarly named remotes in the graph.
/// A removal of the last selected ref falls back to the current branch.
pub(super) fn remote_changed(filter: &mut Filter, old: &str, new: Option<&str>) {
    let Filter::Selected(ids) = filter else {
        return;
    };
    let prefix = format!("refs/remotes/{old}/");
    ids.retain_mut(|id| {
        let Some(branch) = id.strip_prefix(&prefix) else {
            return true;
        };
        let Some(name) = new else { return false };
        *id = format!("refs/remotes/{name}/{branch}");
        true
    });
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        *filter = Filter::Current;
    }
}

impl Picker {
    fn rows(&self, q: &str) -> Vec<Item> {
        let item = |label: String, detail: String, choice: RefPick, on: bool| Item {
            label,
            detail,
            icon: if choice == RefPick::Apply {
                "ref-apply"
            } else if on {
                "ref-on"
            } else {
                "ref-off"
            }
            .into(),
            action: Action::HistoryRef(self.ticket, choice),
            active: false,
            depth: 0,
        };
        let Some(refs) = &self.refs else {
            return vec![Item {
                label: "Reading branches and tags…".into(),
                detail: String::new(),
                icon: "refresh".into(),
                action: Action::HistoryRef(self.ticket, RefPick::Waiting),
                active: false,
                depth: 0,
            }];
        };
        let query = q.trim().to_lowercase();
        let mut rows = vec![];
        if query.is_empty() {
            rows.push(item(
                "All references".into(),
                "Branches and tags".into(),
                RefPick::All,
                self.draft == Filter::All,
            ));
            rows.push(item(
                "Current branch".into(),
                "HEAD".into(),
                RefPick::Current,
                self.draft == Filter::Current,
            ));
        }
        let checked: HashSet<_> = match &self.draft {
            Filter::Selected(ids) => ids.iter().collect(),
            _ => HashSet::new(),
        };
        let mut found = 0;
        for (index, r) in refs.iter().enumerate() {
            let kind = match r.kind {
                RefKind::Local => "Local",
                RefKind::Remote => "Remote",
                RefKind::Tag => "Tag",
            };
            if !query.is_empty() {
                let key = format!("{kind} {} {}", r.id, r.oid).to_lowercase();
                if !query.split_whitespace().all(|word| key.contains(word)) {
                    continue;
                }
            }
            found += 1;
            if found <= 250 {
                rows.push(item(
                    r.name.clone(),
                    format!("{kind}  ·  {:.8}", r.oid),
                    RefPick::Toggle(index),
                    checked.contains(&r.id),
                ));
            }
        }
        if rows.is_empty() {
            return rows;
        }
        let detail = if found > 250 {
            format!("250 of {found} · Refine search")
        } else {
            "Ctrl+Enter".into()
        };
        let apply = item(
            format!("Apply  ·  {}", label(&self.draft)),
            detail,
            RefPick::Apply,
            false,
        );
        // Keep the Apply row within easy reach, including with a long match list.
        rows.insert(0, apply);
        rows
    }

    fn toggle(&mut self, pick: RefPick) -> Result<(), String> {
        let refs = self.refs.as_ref().ok_or("Still loading references")?;
        match pick {
            RefPick::All => self.draft = Filter::All,
            RefPick::Current => self.draft = Filter::Current,
            RefPick::Toggle(i) => {
                let id = &refs.get(i).ok_or("Reference unavailable")?.id;
                if !matches!(self.draft, Filter::Selected(_)) {
                    self.draft = Filter::Selected(vec![]);
                }
                if let Filter::Selected(ids) = &mut self.draft {
                    match ids.binary_search(id) {
                        Ok(pos) => {
                            ids.remove(pos);
                        }
                        Err(pos) => ids.insert(pos, id.clone()),
                    }
                }
            }
            RefPick::Waiting | RefPick::Apply => return Err("Select a filter first".into()),
        }
        Ok(())
    }
}

impl App {
    pub(in crate::app) fn dismiss_history_filter(&mut self) {
        // Leave a pending ticket until its reply arrives. That distinguishes
        // it from a refresh of the selected references behind the graph.
        if self.scm.ref_menu.as_ref().is_some_and(|m| m.refs.is_some()) {
            self.scm.ref_menu = None;
        }
    }
    pub(in crate::app) fn saved_history_filter(&self) -> Option<Vec<String>> {
        match &self.scm.filter {
            Filter::All => None,
            Filter::Current => Some(vec![]),
            Filter::Selected(ids) => Some(ids.clone()),
        }
    }

    pub(in crate::app) fn restore_history_filter(&mut self, ids: Option<Vec<String>>) {
        self.scm.filter = match ids {
            None => Filter::All,
            Some(list) if list.is_empty() => Filter::Current,
            Some(list) => Filter::Selected(list),
        };
    }

    pub(super) fn open_history_filter(&mut self) -> Result<(), String> {
        self.start_git(Job::History(Read::Refs))?;
        self.scm.ref_menu = Some(Picker {
            ticket: self.scm.id,
            draft: self.scm.filter.clone(),
            refs: None,
        });
        self.choice = 0;
        set(self.ui.filter, String::new());
        set(self.ui.palette, PICKER.into());
        self.history_ref_choices();
        self.focus(Focus::Palette);
        Ok(())
    }

    pub(super) fn history_refs_ready(&mut self, mut refs: Vec<Reference>) -> Option<Read> {
        if let Some(menu) = self
            .scm
            .ref_menu
            .as_mut()
            .filter(|p| p.ticket == self.scm.id)
        {
            if self.ui.palette.get_untracked() != PICKER {
                self.scm.ref_menu = None;
                return None;
            }
            menu.draft = resolve(&menu.draft, &refs);
            // Keep indexes fixed until the picker closes. A checkbox toggle
            // must never move another row underneath the pointer.
            let selected: HashSet<_> = match &menu.draft {
                Filter::Selected(ids) => ids.iter().collect(),
                _ => HashSet::new(),
            };
            refs.sort_by_cached_key(|r| (!selected.contains(&r.id), r.kind, r.name.to_lowercase()));
            menu.refs = Some(refs);
            self.choice = 1;
            self.history_ref_choices();
            return None;
        }
        // Re-resolve saved IDs before the first page. Missing refs cannot
        // silently turn into a similarly named ref from a different namespace.
        let history = self.scm.history.as_ref().filter(|h| !h.head.is_empty())?;
        let valid = resolve(&self.scm.filter, &refs);
        if valid != self.scm.filter {
            self.status(format!(
                "History references changed · Showing {}",
                label(&valid)
            ));
            self.scm.filter = valid;
            set(self.ui.scm.history_filter, label(&self.scm.filter));
        }
        Some(Read::Filtered {
            head: history.head.clone(),
            filter: self.scm.filter.clone(),
        })
    }

    pub(super) fn history_ref_choices(&mut self) {
        let query = self.ui.filter.get_untracked();
        let mut rows = self
            .scm
            .ref_menu
            .as_ref()
            .map(|p| p.rows(&query))
            .unwrap_or_default();
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(item) = rows.get_mut(self.choice) {
            item.active = true;
        }
        set(self.ui.choices, rows);
    }

    pub(in crate::app) fn pick_history_ref(
        &mut self,
        ticket: u64,
        pick: RefPick,
    ) -> Result<(), String> {
        if self.ui.palette.get_untracked() != PICKER
            || !self
                .scm
                .ref_menu
                .as_ref()
                .is_some_and(|m| m.ticket == ticket)
        {
            return Err("Reference picker expired · Reopen the filter".into());
        }
        if pick == RefPick::Waiting {
            return Ok(());
        }
        if pick == RefPick::Apply {
            return self.apply_history_refs();
        }
        self.scm.ref_menu.as_mut().unwrap().toggle(pick)?;
        self.history_ref_choices();
        Ok(())
    }

    pub(in crate::app) fn apply_history_refs(&mut self) -> Result<(), String> {
        let menu = self
            .scm
            .ref_menu
            .as_ref()
            .filter(|m| m.refs.is_some() && self.ui.palette.get_untracked() == PICKER)
            .ok_or("Open the filter and wait for Git references")?;
        if matches!(&menu.draft,Filter::Selected(ids) if ids.is_empty()) {
            return Err("Select a reference, Current branch or All references".into());
        }
        self.scm.filter = menu.draft.clone();
        self.scm.ref_menu = None;
        set(self.ui.palette, String::new());
        self.focus(if self.diff_open() {
            Focus::Diff
        } else {
            Focus::Code
        });
        self.scm_cmd("gitHistory")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    #[test]
    fn rename_and_remove_in_history_only_rewrite_the_exact_remote_namespace() {
        let mut filter = Filter::Selected(vec![
            "refs/remotes/origin/team/main".into(),
            "refs/remotes/origin2/team/main".into(),
            "refs/tags/origin/team/main".into(),
            "refs/heads/origin/team/main".into(),
        ]);
        remote_changed(&mut filter, "origin", Some("backup"));
        let Filter::Selected(ids) = &filter else {
            panic!("filter lost")
        };
        assert!(ids.contains(&"refs/remotes/backup/team/main".to_owned()));
        remote_changed(&mut filter, "backup", None);
        assert_eq!(
            filter,
            Filter::Selected(vec![
                "refs/heads/origin/team/main".into(),
                "refs/remotes/origin2/team/main".into(),
                "refs/tags/origin/team/main".into(),
            ])
        );
        filter = Filter::Selected(vec!["refs/remotes/origin/main".into()]);
        remote_changed(&mut filter, "origin", None);
        assert_eq!(filter, Filter::Current);
    }

    #[test]
    fn saved_ref_ids_keep_namespaces_and_fallback_to_head() {
        let tag = Reference {
            id: "refs/tags/release".into(),
            name: "release".into(),
            kind: RefKind::Tag,
            oid: "12345678".into(),
        };
        let both = Filter::Selected(vec![
            tag.id.clone(),
            "refs/heads/release".into(),
            tag.id.clone(),
        ]);
        let kept = resolve(&both, std::slice::from_ref(&tag));
        assert_eq!(label(&kept), "#release");
        assert_eq!(kept, Filter::Selected(vec![tag.id]));
        assert_eq!(resolve(&kept, &[]), Filter::Current);
        assert_eq!(resolve(&Filter::All, &[]), Filter::All);
    }

    #[test]
    fn select_apply_cancel_and_restore_graph_scope() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let git = |args: &[&str]| {
            let mut cmd = Command::new("git");
            for key in [
                "GIT_DIR",
                "GIT_WORK_TREE",
                "GIT_COMMON_DIR",
                "GIT_INDEX_FILE",
                "GIT_OBJECT_DIRECTORY",
            ] {
                cmd.env_remove(key);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x08000000);
            }
            let result = cmd
                .current_dir(&root)
                .args([
                    "-c",
                    "user.name=Tester",
                    "-c",
                    "user.email=test@example.invalid",
                    "-c",
                    "commit.gpgsign=false",
                    "-c",
                    "tag.gpgsign=false",
                    "-c",
                    "core.hooksPath=.git/disabled",
                ])
                .args(args)
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{args:?} {}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        git(&["init", "-q", "-b", "main"]);
        git(&["commit", "--allow-empty", "-qm", "base"]);
        git(&["tag", "release"]);
        git(&["switch", "-qc", "release"]);
        git(&["commit", "--allow-empty", "-qm", "feature"]);
        git(&["switch", "-q", "main"]);
        git(&["commit", "--allow-empty", "-qm", "tip"]);
        let window = WindowApp::new();
        window.renderer().set_viewport(1280, 720, 1.).unwrap();
        let mut app = create(&window, &root);
        window
            .mount(ui::workbench(app.ui, app.bus.clone()))
            .unwrap();
        let wait = |app: &mut App| {
            let started = Instant::now();
            loop {
                app.poll();
                window
                    .app()
                    .settle(glory::App::DEFAULT_SETTLE_PASSES)
                    .unwrap();
                if !app.scm.busy {
                    break;
                }
                assert!(
                    started.elapsed() < Duration::from_secs(20),
                    "Git history timed out"
                );
                thread::sleep(Duration::from_millis(5));
            }
        };
        let subjects = |app: &App| {
            app.scm
                .history
                .as_ref()
                .unwrap()
                .commits
                .iter()
                .map(|c| c.subject.clone())
                .collect::<Vec<_>>()
        };
        app.cmd("gitHistory").unwrap();
        wait(&mut app);
        assert_eq!(subjects(&app).len(), 3);
        app.cmd("gitHistoryFilter").unwrap();
        wait(&mut app);
        let old_ticket = app.scm.id;
        for query in ["local release", "tag release"] {
            app.act(Action::Filter(query.into())).unwrap();
            app.act(Action::Cmd("choose".into())).unwrap();
            assert_eq!(app.ui.palette.get_untracked(), PICKER);
            assert_eq!(app.ui.choices.get_untracked()[1].icon, "ref-on");
        }
        app.apply_history_refs().unwrap();
        wait(&mut app);
        assert_eq!(subjects(&app), ["feature", "base"]);
        assert_eq!(app.ui.scm.history_filter.get_untracked(), "2 refs");
        app.store = Some(devet_storage::Store::at(root.join("state")));
        app.remember();
        app.cmd("gitHistoryFilter").unwrap();
        wait(&mut app);
        assert!(app.pick_history_ref(old_ticket, RefPick::All).is_err());
        app.pick_history_ref(app.scm.id, RefPick::Current).unwrap();
        app.act(Action::Cmd("dismiss".into())).unwrap();
        assert_eq!(subjects(&app), ["feature", "base"]);
        assert_eq!(label(&app.scm.filter), "2 refs");
        app.cmd("gitHistoryFilter").unwrap();
        app.act(Action::Cmd("dismiss".into())).unwrap();
        wait(&mut app);
        assert!(app.ui.palette.get_untracked().is_empty());
        assert!(app.scm.ref_menu.is_none());
        app.cmd("gitHistoryCurrent").unwrap();
        wait(&mut app);
        assert_eq!(subjects(&app), ["tip", "base"]);
        app.cmd("gitHistoryAll").unwrap();
        wait(&mut app);
        assert_eq!(subjects(&app).len(), 3);
        app.restore(false);
        assert_eq!(label(&app.scm.filter), "2 refs");
        git(&["branch", "-D", "release"]);
        app.cmd("gitHistory").unwrap();
        wait(&mut app);
        assert_eq!(subjects(&app), ["base"]);
        assert_eq!(label(&app.scm.filter), "#release");
        git(&["tag", "-d", "release"]);
        app.cmd("gitHistory").unwrap();
        wait(&mut app);
        assert_eq!(subjects(&app), ["tip", "base"]);
        assert_eq!(app.scm.filter, Filter::Current);
    }
}
