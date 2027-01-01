//! The visible repository set, active root and Shift anchor are distinct.
//! Paths survive sorting and rescans, while indices apply only to one gesture.
use super::Selection;
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default)]
pub struct Visibility {
    order: Vec<PathBuf>,
    shown: HashSet<PathBuf>,
    active: Option<PathBuf>,
    anchor: Option<PathBuf>,
}

impl Visibility {
    pub fn sync(&mut self, ordered: &[PathBuf], active: Option<&Path>) {
        // The empty initial snapshot counts as showing all repositories.
        let all = self.shown.len() == self.order.len();
        let mut known = HashSet::new();
        self.order = ordered
            .iter()
            .filter(|&root| !root.as_os_str().is_empty() && known.insert(root.as_path()))
            .cloned()
            .collect();
        if all {
            self.shown = self.order.iter().cloned().collect();
        } else {
            self.shown.retain(|root| known.contains(root.as_path()));
        }
        if self.anchor.as_deref().is_some_and(|p| !known.contains(p)) {
            self.anchor = None;
        }
        self.reconcile(active);
    }

    pub fn restore(&mut self, visible: &[PathBuf], active: Option<&Path>) {
        // An absent selection in an older session means the default (all).
        let saved: HashSet<_> = visible.iter().map(PathBuf::as_path).collect();
        self.shown = self
            .order
            .iter()
            .filter(|root| saved.is_empty() || saved.contains(root.as_path()))
            .cloned()
            .collect();
        self.anchor = None;
        self.reconcile(active);
    }

    fn reconcile(&mut self, active: Option<&Path>) {
        let requested = active.and_then(|p| self.order.iter().find(|root| root.as_path() == p));
        if let Some(root) = requested {
            self.shown.insert(root.clone());
        }
        if self.shown.is_empty()
            && let Some(first) = self.order.first()
        {
            self.shown.insert(first.clone());
        }
        self.active = requested
            .or_else(|| self.active.as_ref().filter(|p| self.shown.contains(*p)))
            .or_else(|| self.order.iter().find(|p| self.shown.contains(*p)))
            .cloned();
        if self.anchor.is_none() {
            self.anchor.clone_from(&self.active);
        }
    }

    pub fn visible(&self) -> Vec<PathBuf> {
        self.order
            .iter()
            .filter(|root| self.shown.contains(*root))
            .cloned()
            .collect()
    }

    pub fn contains(&self, root: &Path) -> bool {
        self.shown.contains(root)
    }

    pub fn apply(&mut self, root: &Path, mode: Selection) -> Result<PathBuf, String> {
        let index = self
            .order
            .iter()
            .position(|p| p == root)
            .ok_or("Repository is no longer available")?;
        let clicked = self.order[index].clone();
        let mut next = clicked.clone();
        match mode {
            Selection::Only => {
                self.shown.clear();
                self.shown.insert(clicked.clone());
            }
            Selection::Toggle if self.shown.contains(root) => {
                next = self
                    .active
                    .as_ref()
                    .filter(|p| p.as_path() != root)
                    .or_else(|| {
                        self.order
                            .iter()
                            .find(|p| p.as_path() != root && self.shown.contains(*p))
                    })
                    .ok_or("At least one repository must stay visible")?
                    .clone();
                self.shown.remove(root);
            }
            Selection::Activate | Selection::Toggle => {
                self.shown.insert(clicked.clone());
            }
            Selection::Range => self.select_range(index),
            Selection::All => {
                self.shown = self.order.iter().cloned().collect();
                if let Some(active) = &self.active {
                    next.clone_from(active);
                }
            }
        }
        if mode != Selection::Range {
            self.anchor = Some(if mode == Selection::All {
                next.clone()
            } else {
                clicked
            });
        }
        self.active = Some(next.clone());
        Ok(next)
    }

    // Shift replaces just the contiguous run around the anchor. Keep other
    // selections and treat a Ctrl-clicked, now hidden anchor as part of its run.
    fn select_range(&mut self, clicked: usize) {
        let anchor = self
            .anchor
            .as_ref()
            .and_then(|path| self.order.iter().position(|p| p == path))
            .unwrap_or(clicked);
        let mut first = anchor;
        let mut last = anchor;
        while first > 0 && self.shown.contains(&self.order[first - 1]) {
            first -= 1;
        }
        while last + 1 < self.order.len() && self.shown.contains(&self.order[last + 1]) {
            last += 1;
        }
        for path in &self.order[first..=last] {
            self.shown.remove(path);
        }
        self.shown.extend(
            self.order[anchor.min(clicked)..=anchor.max(clicked)]
                .iter()
                .cloned(),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Selection::*;

    fn roots(names: &str) -> Vec<PathBuf> {
        names.split_whitespace().map(PathBuf::from).collect()
    }

    fn apply(state: &mut Visibility, name: &str, mode: Selection) -> PathBuf {
        let active = state.apply(Path::new(name), mode).unwrap();
        assert!(state.contains(&active));
        active
    }

    #[test]
    fn initially_all_then_partial_selection_survives_sort_and_rescan() {
        let mut state = Visibility::default();
        state.sync(&[], None);
        state.sync(&roots("b a a c"), Some(Path::new("a")));
        assert_eq!(state.visible(), roots("b a c"));
        state.sync(&roots("a b c d"), Some(Path::new("a")));
        assert_eq!(state.visible(), roots("a b c d"));
        apply(&mut state, "a", Only);
        apply(&mut state, "c", Toggle);
        state.sync(&roots("d c b a e"), Some(Path::new("c")));
        assert_eq!(state.visible(), roots("c a"));
        state.sync(&roots("d a e"), Some(Path::new("d")));
        assert!(!state.contains(Path::new("c")));
        assert_eq!(state.visible(), roots("d a"));
        state.sync(&roots("e f"), None);
        assert_eq!(state.visible(), roots("e"));
        state.sync(&[], None);
        assert!(state.visible().is_empty());
        assert!(state.active.is_none() && state.anchor.is_none());
    }

    #[test]
    fn toggle_refuses_the_last_and_switches_focus_only_when_needed() {
        let mut state = Visibility::default();
        state.sync(&roots("c a b"), Some(Path::new("a")));
        assert_eq!(apply(&mut state, "b", Toggle), Path::new("a"));
        assert_eq!(apply(&mut state, "a", Toggle), Path::new("c"));
        assert!(state.apply(Path::new("c"), Toggle).is_err());
        assert_eq!(state.visible(), roots("c"));
        assert_eq!(apply(&mut state, "b", Toggle), Path::new("b"));
        assert_eq!(apply(&mut state, "a", Activate), Path::new("a"));
        assert_eq!(state.visible(), roots("c a b"));
        assert_eq!(apply(&mut state, "b", Only), Path::new("b"));
        assert_eq!(state.visible(), roots("b"));
        assert_eq!(apply(&mut state, "a", All), Path::new("b"));
        assert_eq!(state.visible(), roots("c a b"));
    }

    #[test]
    fn shift_replaces_the_anchor_run_in_both_directions_and_keeps_other_runs() {
        let mut state = Visibility::default();
        let order = roots("a b c d e f g");
        state.sync(&order, None);
        apply(&mut state, "a", Only);
        apply(&mut state, "e", Toggle);
        assert_eq!(apply(&mut state, "g", Range), Path::new("g"));
        assert_eq!(state.visible(), roots("a e f g"));
        state.sync(&order, Some(Path::new("g")));
        apply(&mut state, "f", Range);
        assert_eq!(state.visible(), roots("a e f"));
        apply(&mut state, "c", Range);
        assert_eq!(state.visible(), roots("a c d e"));
        apply(&mut state, "e", Range);
        assert_eq!(state.visible(), roots("a e"));
        // The last Ctrl-clicked path is still the anchor after it is hidden.
        apply(&mut state, "e", Toggle);
        apply(&mut state, "d", Range);
        assert_eq!(state.visible(), roots("a d e"));
    }

    #[test]
    fn range_anchor_follows_the_root_and_falls_back_if_removed() {
        let mut state = Visibility::default();
        state.sync(&roots("a b c d e f"), Some(Path::new("c")));
        apply(&mut state, "e", Range);
        assert_eq!(state.visible(), roots("c d e"));
        state.sync(&roots("f e d c b a"), Some(Path::new("e")));
        apply(&mut state, "b", Range);
        assert_eq!(state.visible(), roots("c b"));
        state.sync(&roots("f e d b a"), Some(Path::new("b")));
        apply(&mut state, "a", Range);
        assert_eq!(state.visible(), roots("b a"));
    }

    #[test]
    fn restore_intersects_saved_paths_and_keeps_the_active_repository_visible() {
        let mut state = Visibility::default();
        state.sync(&roots("one/app 二/app other"), Some(Path::new("one/app")));
        state.restore(&roots("other deleted other"), Some(Path::new("二/app")));
        assert_eq!(state.visible(), roots("二/app other"));
        assert!(!state.contains(Path::new("app")));
        assert!(!state.contains(Path::new("deleted")));
        let mut proposal = state.clone();
        apply(&mut proposal, "other", Only);
        assert_eq!(state.visible(), roots("二/app other"));
        state.restore(&roots("missing"), Some(Path::new("other")));
        assert_eq!(state.visible(), roots("other"));
        state.restore(&[], Some(Path::new("missing")));
        assert_eq!(state.visible(), roots("one/app 二/app other"));
    }

    #[test]
    fn unknown_roots_and_empty_discovery_are_never_action_targets() {
        let mut state = Visibility::default();
        for order in [vec![], roots("a b c")] {
            state.sync(&order, Some(Path::new("unknown")));
            let before = state.clone();
            for mode in [Only, Toggle, Range, Activate, All] {
                assert!(state.apply(Path::new("unknown"), mode).is_err());
                assert_eq!(state.visible(), before.visible());
                assert_eq!(state.active, before.active);
                assert_eq!(state.anchor, before.anchor);
            }
        }
    }
}
