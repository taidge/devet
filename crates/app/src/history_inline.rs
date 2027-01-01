//! Each graph group uses a full commit ID or a direction label as its key.
//! These cannot collide. A token identifies one opening of that group.
use super::*;
use git::tree::Node;

#[derive(Default)]
pub(super) struct Expanded {
    groups: std::collections::HashMap<String, GroupRows>,
    // Only this group's selected file may be painted as active.
    active: Option<String>,
}

struct GroupRows {
    token: u64,
    body: Body,
}

enum Body {
    Loading,
    Failed(String),
    Files(Vec<File>, history_tree::Paths),
}

impl Expanded {
    pub(super) fn expand(&mut self, key: &str, token: u64) {
        if self.matches(key, token) {
            return;
        }
        self.collapse(key);
        self.groups.insert(
            key.to_owned(),
            GroupRows {
                token,
                body: Body::Loading,
            },
        );
    }

    pub(super) fn collapse(&mut self, key: &str) {
        self.groups.remove(key);
        if self.active.as_deref() == Some(key) {
            self.active = None;
        }
    }

    pub(super) fn contains(&self, key: &str) -> bool {
        self.groups.contains_key(key)
    }

    pub(super) fn file(&self, key: &str, token: u64, index: usize) -> Option<&File> {
        let group = self.groups.get(key).filter(|g| g.token == token)?;
        let Body::Files(files, _) = &group.body else {
            return None;
        };
        files.get(index)
    }

    pub(super) fn matches(&self, key: &str, token: u64) -> bool {
        self.groups
            .get(key)
            .is_some_and(|group| group.token == token)
    }

    pub(super) fn finish(
        &mut self,
        key: &str,
        token: u64,
        result: Result<Vec<File>, String>,
    ) -> bool {
        let Some(group) = self
            .groups
            .get_mut(key)
            .filter(|g| g.token == token && matches!(g.body, Body::Loading))
        else {
            return false;
        };
        group.body = match result {
            Ok(files) => {
                // Reuse the full history view's natural order, pagination
                // and visibility checks. Actions retain original file IDs.
                let mut paths = history_tree::Paths::default();
                paths.reset(&files, false);
                Body::Files(files, paths)
            }
            Err(reason) => Body::Failed(reason),
        };
        true
    }

    fn ready(
        &mut self,
        key: &str,
        token: u64,
    ) -> Result<(&[File], &mut history_tree::Paths), String> {
        match self.groups.get_mut(key) {
            Some(GroupRows {
                token: current,
                body: Body::Files(files, paths),
            }) if *current == token => Ok((files, paths)),
            _ => Err("Changes are no longer available. Expand the group again.".into()),
        }
    }

    pub(super) fn more(&mut self, key: &str, token: u64) -> Result<(), String> {
        let (_, paths) = self.ready(key, token)?;
        if !paths.more() {
            return Err("All files in this group are already visible".into());
        }
        paths.extend();
        Ok(())
    }

    pub(super) fn select(&mut self, key: &str, token: u64, file: usize) -> Result<File, String> {
        let (files, paths) = self.ready(key, token)?;
        paths.select(file)?;
        let entry = files[file].clone();
        self.active = Some(key.to_owned());
        Ok(entry)
    }

    pub(super) fn insert_rows(&self, rows: &mut Vec<Item>, commits: &[Commit], view: u64) {
        if self.groups.is_empty() {
            return;
        }
        // Divergence rows have already been inserted; their screen offsets
        // have no bearing on the commit indices carried by graph actions.
        let parents = std::mem::take(rows);
        rows.reserve(parents.len() + self.groups.len());
        for mut parent in parents {
            let target = match parent.action {
                Action::Scm(Git::HistoryEntry(id, index)) if id == view => {
                    commits.get(index).map(|c| {
                        (
                            c.oid.as_str(),
                            Parent::Commit(index),
                            if c.merge { "merge-open" } else { "commit-open" },
                        )
                    })
                }
                Action::Scm(Git::Divergence(id, direction)) if id == view => Some((
                    direction.label(),
                    Parent::Range(direction),
                    match direction {
                        Direction::Incoming => "incoming-open",
                        Direction::Outgoing => "outgoing-open",
                    },
                )),
                _ => None,
            };
            if let Some((key, owner, icon)) = target
                && let Some(group) = self.groups.get(key)
            {
                parent.icon = icon.into();
                rows.push(parent);
                group.append(rows, view, owner, self.active.as_deref() == Some(key));
            } else {
                rows.push(parent);
            }
        }
    }
}

impl GroupRows {
    fn append(&self, rows: &mut Vec<Item>, view: u64, parent: Parent, selected: bool) {
        let token = self.token;
        let note = |icon: &str, label: &str, detail: &str| Item {
            icon: icon.into(),
            label: label.into(),
            detail: detail.into(),
            action: Action::Scm(match parent {
                Parent::Commit(commit) => Git::HistoryInlineNote(view, commit, token),
                Parent::Range(direction) => Git::RangeInlineNote(view, direction, token),
            }),
            depth: 1,
            active: false,
        };
        match &self.body {
            Body::Loading => rows.push(note("loading", "Loading changes…", "")),
            Body::Failed(reason) => rows.push(note("error", "Unable to load changes", reason)),
            Body::Files(files, _) if files.is_empty() => {
                rows.push(note("empty", "No file changes", ""))
            }
            Body::Files(files, paths) => {
                for (node, active) in paths.page() {
                    let Node::File { index, .. } = *node else {
                        continue;
                    };
                    let file = &files[index];
                    let path = file.path.display();
                    let detail = match &file.previous {
                        Some(old) => format!("{} → {path}", old.display()),
                        None => path.to_string(),
                    };
                    let open = matches!(file.kind, 'A' | 'D');
                    rows.push(Item {
                        icon: file.kind.to_string(),
                        label: name(&file.path),
                        detail,
                        depth: 1,
                        active: selected && active,
                        action: Action::Scm(match parent {
                            Parent::Commit(commit) => Git::HistoryInline {
                                view,
                                commit,
                                token,
                                file: index,
                                open,
                            },
                            Parent::Range(direction) => Git::RangeInline {
                                view,
                                direction,
                                token,
                                file: index,
                                open,
                            },
                        }),
                    });
                }
                if paths.more() {
                    rows.push(Item {
                        icon: "more".into(),
                        label: "Show more files".into(),
                        detail: format!("{} files", files.len()),
                        depth: 1,
                        active: false,
                        action: Action::Scm(match parent {
                            Parent::Commit(commit) => Git::HistoryInlineMore(view, commit, token),
                            Parent::Range(direction) => {
                                Git::RangeInlineMore(view, direction, token)
                            }
                        }),
                    });
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(n: usize) -> Commit {
        let mut c = Commit::default();
        c.oid = format!("{n:040x}");
        c.merge = n == 2;
        c
    }

    fn file(path: &str, kind: char) -> File {
        File {
            path: path.into(),
            previous: None,
            kind,
        }
    }

    fn graph_rows(model: &Expanded, commits: &[Commit], view: u64) -> Vec<Item> {
        let mut rows = Vec::new();
        for (index, c) in commits.iter().enumerate() {
            let row = Item {
                label: format!("commit {index}"),
                detail: String::new(),
                depth: 0,
                active: index == 0,
                icon: if c.merge { "merge" } else { "commit" }.into(),
                action: Action::Scm(Git::HistoryEntry(view, index)),
            };
            if index == 1 {
                rows.push(Item {
                    icon: "incoming".into(),
                    action: Action::Scm(Git::Divergence(view, Direction::Incoming)),
                    ..row.clone()
                });
            }
            rows.push(row);
        }
        model.insert_rows(&mut rows, commits, view);
        rows
    }

    fn with_ranges(model: &Expanded, commits: &[Commit]) -> Vec<Item> {
        let mut rows = graph_rows(&Expanded::default(), commits, 19);
        rows.push(Item {
            icon: "outgoing".into(),
            action: Action::Scm(Git::Divergence(19, Direction::Outgoing)),
            ..rows[1].clone()
        });
        model.insert_rows(&mut rows, commits, 19);
        rows
    }

    #[test]
    fn both_directions_and_commits_keep_independent_pages_and_actions() {
        let commits = [commit(1), commit(2)];
        let oid = commits[0].oid.as_str();
        let incoming = Direction::Incoming.label();
        let outgoing = Direction::Outgoing.label();
        let mut model = Expanded::default();
        for (key, token, kind) in [(oid, 31, 'M'), (incoming, 32, 'A'), (outgoing, 33, 'D')] {
            model.expand(key, token);
            let files = (0..=GROUP_SIZE)
                .rev()
                .map(|n| file(&format!("dir/f{n}"), kind))
                .collect();
            assert!(model.finish(key, token, Ok(files)));
        }
        let rows = with_ranges(&model, &commits);
        assert_eq!(rows.iter().filter(|r| r.icon == "more").count(), 3);
        let first = GROUP_SIZE + 2;
        let second = 2 * first + 1;
        assert_eq!(rows[0].icon, "commit-open");
        assert_eq!(rows[first].icon, "incoming-open");
        assert_eq!(rows[second].icon, "outgoing-open");
        assert!(matches!(
            rows[first + 1].action,
            Action::Scm(Git::RangeInline {
                view: 19,
                direction: Direction::Incoming,
                token: 32,
                file: GROUP_SIZE,
                open: true
            })
        ));
        assert!(matches!(
            rows[second + 1].action,
            Action::Scm(Git::RangeInline {
                view: 19,
                direction: Direction::Outgoing,
                token: 33,
                file: GROUP_SIZE,
                open: true
            })
        ));
        assert!(matches!(
            rows[first + GROUP_SIZE + 1].action,
            Action::Scm(Git::RangeInlineMore(19, Direction::Incoming, 32))
        ));
        assert!(model.more(incoming, 33).is_err());
        assert!(model.select(incoming, 32, 0).is_err());
        model.more(incoming, 32).unwrap();
        assert!(model.select(incoming, 32, 0).is_ok());
        assert!(model.select(outgoing, 33, 0).is_err());
        assert!(model.select(oid, 31, 0).is_err());
        let rows = with_ranges(&model, &commits);
        assert_eq!(rows.iter().filter(|r| r.icon == "more").count(), 2);
        assert!(rows[first + GROUP_SIZE + 1].active);
        model.select(outgoing, 33, GROUP_SIZE).unwrap();
        let rows = with_ranges(&model, &commits);
        assert!(!rows[first + GROUP_SIZE + 1].active);
        assert!(rows[second + 1].active);
        model.collapse(incoming);
        assert!(!model.contains(incoming));
        assert!(model.matches(outgoing, 33) && model.matches(oid, 31));
    }

    #[test]
    fn range_notes_are_bound_to_their_view_and_expansion_generation() {
        let commits = [commit(1), commit(2)];
        let key = Direction::Incoming.label();
        let mut model = Expanded::default();
        model.expand(key, 1);
        let rows = with_ranges(&model, &commits);
        assert_eq!(rows[2].icon, "loading");
        assert!(matches!(
            rows[2].action,
            Action::Scm(Git::RangeInlineNote(19, Direction::Incoming, 1))
        ));
        assert!(model.finish(key, 1, Err("missing upstream".into())));
        let rows = with_ranges(&model, &commits);
        assert_eq!(rows[2].icon, "error");
        assert_eq!(rows[2].detail, "missing upstream");
        model.expand(key, 2);
        assert!(!model.finish(key, 1, Ok(vec![file("old", 'M')])));
        assert!(model.finish(key, 2, Ok(vec![])));
        assert_eq!(with_ranges(&model, &commits)[2].icon, "empty");
        let mut stale = vec![rows[1].clone()];
        model.insert_rows(&mut stale, &commits, 20);
        assert_eq!(stale.len(), 1);
    }

    #[test]
    fn same_prefix_and_filename_keep_distinct_actions_across_graph_pages() {
        let commits = [commit(1), commit(2), commit(3)];
        let (a, b) = (&commits[0].oid, &commits[1].oid);
        let mut model = Expanded::default();
        model.expand(a, 11);
        model.expand(b, 12);
        assert!(model.finish(b, 12, Ok(vec![file("b/lib.rs", 'D')])));
        assert!(model.finish(a, 11, Ok(vec![file("a/lib.rs", 'A')])));
        assert_eq!(model.select(a, 11, 0).unwrap().kind, 'A');
        let first = graph_rows(&model, &commits[..2], 7);
        assert!(first[0].active && first[1].active && !first[4].active);
        assert_eq!(first[0].icon, "commit-open");
        assert_eq!(first[2].icon, "incoming");
        assert_eq!(first[3].icon, "merge-open");
        assert_eq!(first[1].label, first[4].label);
        assert_eq!(first[1].detail, "a/lib.rs");
        assert!(matches!(
            first[1].action,
            Action::Scm(Git::HistoryInline {
                view: 7,
                commit: 0,
                token: 11,
                file: 0,
                open: true
            })
        ));
        assert!(model.select(b, 11, 0).is_err());
        assert_eq!(model.select(b, 12, 0).unwrap().kind, 'D');
        let next = graph_rows(&model, &commits, 8);
        assert_eq!(next.len(), 6);
        assert!(next[4].active && !next[1].active);
        assert!(matches!(
            next[4].action,
            Action::Scm(Git::HistoryInline {
                view: 8,
                commit: 1,
                token: 12,
                file: 0,
                open: true
            })
        ));
        assert_eq!(next[5].icon, "commit");
        model.collapse(b);
        let rows = graph_rows(&model, &commits, 8);
        assert!(model.contains(a) && !model.contains(b));
        assert!(!rows[1].active);
        assert_eq!(rows[3].icon, "merge");
    }

    #[test]
    fn only_a_pending_generation_accepts_a_reply_and_notes_are_not_files() {
        let commits = [commit(9)];
        let oid = &commits[0].oid;
        let mut model = Expanded::default();
        model.expand(oid, 1);
        let loading = graph_rows(&model, &commits, 3);
        assert_eq!(loading[1].icon, "loading");
        assert!(matches!(
            loading[1].action,
            Action::Scm(Git::HistoryInlineNote(3, 0, 1))
        ));
        assert!(model.more(oid, 1).is_err() && model.select(oid, 1, 0).is_err());
        model.collapse(oid);
        assert!(!model.finish(oid, 1, Ok(vec![])));
        model.expand(oid, 2);
        assert!(!model.finish(oid, 1, Err("old".into())));
        assert!(model.finish(oid, 2, Err("missing tree".into())));
        assert!(!model.finish(oid, 2, Ok(vec![])));
        let error = graph_rows(&model, &commits, 3);
        assert_eq!(error[1].detail, "missing tree");
        assert_eq!(error[1].icon, "error");
        assert!(model.select(oid, 2, 0).is_err());
        model.expand(oid, 3);
        assert!(model.finish(oid, 3, Ok(vec![])));
        assert!(model.matches(oid, 3) && !model.matches(oid, 2));
        assert_eq!(graph_rows(&model, &commits, 3)[1].icon, "empty");
        assert!(model.select(oid, 3, 0).is_err() && model.more(oid, 3).is_err());
    }

    #[test]
    fn sorted_visible_original_indices_gate_selection_and_paging_per_commit() {
        let commits = [commit(1), commit(2)];
        let mut model = Expanded::default();
        for (i, c) in commits.iter().enumerate() {
            let token = i as u64;
            model.expand(&c.oid, token);
            let files = (0..=GROUP_SIZE)
                .rev()
                .map(|n| file(&format!("src/f{n}"), 'M'))
                .collect();
            assert!(model.finish(&c.oid, token, Ok(files)));
        }
        let (a, b) = (&commits[0].oid, &commits[1].oid);
        let rows = graph_rows(&model, &commits, 13);
        assert_eq!(rows[3].label, "f2");
        assert_eq!(rows[11].label, "f10");
        assert_eq!(rows[3].depth, 1);
        assert!(matches!(
            rows[1].action,
            Action::Scm(Git::HistoryInline {
                view: 13,
                commit: 0,
                token: 0,
                file: GROUP_SIZE,
                open: false
            })
        ));
        assert!(matches!(
            rows[GROUP_SIZE + 1].action,
            Action::Scm(Git::HistoryInlineMore(13, 0, 0))
        ));
        assert!(model.select(a, 0, GROUP_SIZE).is_ok());
        assert!(model.select(a, 0, 0).is_err());
        assert!(model.more(a, 1).is_err());
        model.more(a, 0).unwrap();
        assert!(model.more(a, 0).is_err());
        assert!(model.select(a, 0, 0).is_ok());
        assert!(model.select(b, 1, 0).is_err());
        assert!(model.select(a, 0, usize::MAX).is_err());
        let rows = graph_rows(&model, &commits, 13);
        assert!(rows[GROUP_SIZE + 1].active);
        assert_eq!(rows.iter().filter(|r| r.icon == "more").count(), 1);
    }

    #[test]
    fn rename_opens_a_diff_with_both_paths_and_never_reuses_a_stale_view() {
        let commits = [commit(1)];
        let oid = &commits[0].oid;
        let mut model = Expanded::default();
        model.expand(oid, 7);
        let renamed = File {
            previous: Some("old.rs".into()),
            ..file("src/new.rs", 'R')
        };
        model.finish(oid, 7, Ok(vec![renamed]));
        let rows = graph_rows(&model, &commits, 1);
        assert_eq!(rows[1].detail, "old.rs → src/new.rs");
        assert_eq!(rows[1].label, "new.rs");
        assert_eq!(rows[1].icon, "R");
        assert!(matches!(
            rows[1].action,
            Action::Scm(Git::HistoryInline { open: false, .. })
        ));
        let mut parent = vec![rows[0].clone()];
        model.insert_rows(&mut parent, &commits, 2);
        assert_eq!(parent.len(), 1);
        model.collapse(oid);
        model.expand(oid, 8);
        model.finish(oid, 8, Ok(vec![file("different", 'M')]));
        assert!(model.select(oid, 7, 0).is_err());
    }
}
