//! A comparison starts from a pinned commit, not a graph row number. The
//! graph may be refiltered or extended while the other endpoint is chosen.
use crate::app::Action;
use crate::git::{
    Action as Git,
    history::{Commit, Pair},
};
use crate::ui::{CompareView, Item};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Selection {
    pinned: Option<(PathBuf, Commit)>,
}

impl Selection {
    pub(super) fn base(&self, root: &Path) -> Option<&Commit> {
        let (owner, commit) = self.pinned.as_ref()?;
        (owner == root).then_some(commit)
    }

    pub(super) fn pin(&mut self, root: &Path, commit: &Commit) {
        self.pinned = Some((root.to_owned(), commit.clone()));
    }

    pub(super) fn clear(&mut self) {
        self.pinned = None;
    }

    pub(super) fn pick(
        &self,
        root: &Path,
        commits: &[Commit],
        index: usize,
        expected: &str,
    ) -> Result<Option<Pair>, String> {
        let base = self.base(root);
        // The caller validates the graph generation. Within the same graph,
        // an old button may still refer to an earlier (or cleared) base.
        if expected != base.map_or("", |commit| commit.oid.as_str()) {
            return Err("Comparison base changed. Select the commit again.".into());
        }
        let target = commits
            .get(index)
            .ok_or("Commit is no longer in this history view")?;
        let Some(base) = base else { return Ok(None) };
        if target.oid == base.oid {
            return Err("Choose a different commit to compare.".into());
        }
        Ok(Some(Pair {
            base: base.clone(),
            target: target.clone(),
        }))
    }

    pub(super) fn view(
        &self,
        root: &Path,
        id: u64,
        commits: &[Commit],
        pair: Option<&Pair>,
    ) -> CompareView {
        let mut view = CompareView {
            view_id: id,
            ..Default::default()
        };
        // An open comparison owns its direction, including after a swap.
        let base = if let Some(pair) = pair {
            view.target.clone_from(&pair.target.oid);
            view.target_subject = subject(&pair.target);
            &pair.base
        } else if let Some(base) = self.base(root) {
            base
        } else {
            return view;
        };
        view.base.clone_from(&base.oid);
        view.subject = subject(base);
        view.index = commits.iter().position(|c| c.oid == base.oid);
        view
    }
}

fn subject(commit: &Commit) -> String {
    if commit.subject.trim().is_empty() {
        "(no subject)".into()
    } else {
        commit.subject.replace(char::is_control, " ")
    }
}

pub(super) fn choices(view: &CompareView, commits: &[Commit], query: &str) -> Vec<Item> {
    let query = query.to_lowercase();
    let terms: Vec<_> = query.split_whitespace().collect();
    let mut rows = Vec::new();
    for (index, commit) in commits.iter().enumerate() {
        let refs = commit.refs.join(", ");
        if !terms.is_empty() {
            let searchable = format!(
                "{} {} {} {} {}",
                commit.oid, refs, commit.author, commit.date, commit.subject
            )
            .to_lowercase();
            if !terms.iter().all(|&term| searchable.contains(term)) {
                continue;
            }
        }
        let pinned = !view.base.is_empty() && commit.oid == view.base;
        let mut detail = format!("{:.8} · {} · {}", commit.oid, commit.author, commit.date);
        if !refs.is_empty() {
            detail.push_str(" · ");
            detail.push_str(&refs);
        }
        let action = if pinned {
            Git::HistoryClear(view.view_id, view.base.clone())
        } else {
            Git::HistoryPick(view.view_id, index, view.base.clone())
        };
        rows.push(Item {
            label: if pinned {
                format!("Clear comparison base · {}", subject(commit))
            } else {
                subject(commit)
            },
            detail: detail.replace(char::is_control, " "),
            icon: if pinned { "clear" } else { "git" }.into(),
            depth: 0,
            active: false,
            action: Action::Scm(action),
        });
        if rows.len() == 250 {
            break;
        }
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(digit: char, subject: &str) -> Commit {
        let mut c = Commit::default();
        // Deliberately share the displayed eight-character prefix.
        c.oid = format!("deadbeef{}", digit.to_string().repeat(32));
        c.subject = subject.into();
        c.author = "Renée".into();
        c.date = "2026-03-19".into();
        c
    }

    #[test]
    fn only_the_complete_current_oid_and_a_valid_distinct_target_can_compare() {
        let root = Path::new("project");
        let commits = [commit('1', "First"), commit('2', "Next")];
        let mut selection = Selection::default();
        assert!(selection.pick(root, &commits, 0, "").unwrap().is_none());
        assert!(selection.pick(root, &commits, 2, "").is_err());
        let base = &commits[0];
        selection.pin(root, base);
        for expected in ["", "deadbeef", &commits[1].oid] {
            assert!(selection.pick(root, &commits, 1, expected).is_err());
        }
        assert!(selection.pick(root, &commits, 0, &base.oid).is_err());
        assert!(
            selection
                .pick(root, &commits, usize::MAX, &base.oid)
                .is_err()
        );
        let pair = selection
            .pick(root, &commits, 1, &base.oid)
            .unwrap()
            .unwrap();
        assert_eq!(pair.base.oid, base.oid);
        assert_eq!(pair.target.oid, commits[1].oid);
        selection.pin(root, &commits[1]);
        assert!(selection.pick(root, &commits, 0, &base.oid).is_err());
        selection.clear();
        assert!(selection.base(root).is_none());
        assert!(selection.pick(root, &commits, 1, &base.oid).is_err());
        assert!(selection.pick(root, &commits, 1, "").unwrap().is_none());
    }

    #[test]
    fn a_pin_is_scoped_to_one_repository_and_keeps_a_snapshot_off_page() {
        let root = Path::new("a");
        let other = Path::new("a/submodule");
        let mut base = commit('a', "Pinned snapshot");
        base.oid = "a".repeat(64);
        let mut selection = Selection::default();
        selection.pin(root, &base);
        base.subject = "Different metadata".into();
        let mut commits = vec![commit('b', "Now loaded")];
        let view = selection.view(root, 4, &commits, None);
        assert_eq!(view.base, base.oid);
        assert_eq!(view.index, None);
        assert_eq!(view.subject, "Pinned snapshot");
        assert!(view.target.is_empty());
        let pair = selection
            .pick(root, &commits, 0, &view.base)
            .unwrap()
            .unwrap();
        assert_eq!(pair.base.subject, "Pinned snapshot");
        commits.push(base);
        assert_eq!(selection.view(root, 4, &commits, None).index, Some(1));
        assert_eq!(
            selection.view(other, 9, &commits, None),
            CompareView {
                view_id: 9,
                ..Default::default()
            }
        );
        assert!(selection.pick(other, &commits, 0, &view.base).is_err());
        selection.pin(other, &commits[0]);
        assert!(selection.base(root).is_none());
    }

    #[test]
    fn swapping_a_pair_changes_both_labels_and_the_graph_index_without_repinning() {
        let root = Path::new("repo");
        let commits = [commit('1', "First"), commit('2', "Second")];
        let mut selection = Selection::default();
        selection.pin(root, &commits[0]);
        let mut pair = selection
            .pick(root, &commits, 1, &commits[0].oid)
            .unwrap()
            .unwrap();
        std::mem::swap(&mut pair.base, &mut pair.target);
        let view = selection.view(root, 23, &commits, Some(&pair));
        assert_eq!(view.view_id, 23);
        assert_eq!(view.index, Some(1));
        assert_eq!(view.base, commits[1].oid);
        assert_eq!(view.subject, "Second");
        assert_eq!(view.target, commits[0].oid);
        assert_eq!(view.target_subject, "First");
        assert_eq!(selection.base(root).unwrap().oid, commits[0].oid);
    }

    #[test]
    fn picker_filters_all_fields_without_renumbering_or_shortening_action_ids() {
        let root = Path::new("repo");
        let mut commits = [
            commit('1', ""),
            commit('2', "修复 Routing"),
            commit('3', "Routing"),
        ];
        commits[1].refs = vec!["HEAD".into(), "feature/Routes".into()];
        let mut selection = Selection::default();
        let initial = selection.view(root, 91, &commits, None);
        let rows = choices(&initial, &commits, "  修复 ROUTES  RENÉE 22222 ");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].label, "修复 Routing");
        assert!(rows[0].action == Action::Scm(Git::HistoryPick(91, 1, String::new())));
        selection.pin(root, &commits[1]);
        let view = selection.view(root, 92, &commits, None);
        let rows = choices(&view, &commits, "routing");
        assert_eq!(rows.len(), 2);
        assert!(rows[0].action == Action::Scm(Git::HistoryClear(92, view.base.clone())));
        assert!(rows[1].action == Action::Scm(Git::HistoryPick(92, 2, view.base.clone())));
        assert_eq!(choices(&view, &commits, "")[0].label, "(no subject)");
        assert!(choices(&view, &commits, "missing-branch").is_empty());
    }
}
