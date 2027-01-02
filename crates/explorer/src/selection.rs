//! Selection of visible rows in the workspace file tree.
use crate::{PathFlavor, relocated_virtual};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    focused: Option<PathBuf>,
    anchor: Option<PathBuf>,
    selected: Vec<PathBuf>,
}

pub type Row = (PathBuf, usize);

/// Host-independent tree selection over virtual string paths (such as SFTP or SSH trees).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VirtualSelection {
    focused: Option<String>,
    anchor: Option<String>,
    selected: Vec<String>,
}

pub type VirtualRow = (String, usize);

fn select_all_indices<T: Eq + std::hash::Hash>(
    rows: &[(T, usize)],
    focused: Option<&T>,
    selected: &[T],
) -> std::ops::Range<usize> {
    let start = focused
        .filter(|p| !selected.contains(p))
        .or_else(|| selected.first())
        .and_then(|path| rows.iter().position(|(p, _)| p == path));
    let parent = start.and_then(|i| rows[..i].iter().rposition(|(_, depth)| *depth < rows[i].1));
    let Some(parent) = parent else {
        return 0..rows.len();
    };
    let first = parent + 1;
    let end = rows[first..]
        .iter()
        .position(|(_, depth)| *depth <= rows[parent].1)
        .map_or(rows.len(), |i| first + i);
    let all = selected.len() == end - first && {
        let set: HashSet<_> = selected.iter().collect();
        rows[first..end].iter().all(|(path, _)| set.contains(path))
    };
    (if all { parent } else { first })..end
}

impl Selection {
    pub fn focused(&self) -> Option<&Path> {
        self.focused.as_deref()
    }

    pub fn selected(&self) -> &[PathBuf] {
        &self.selected
    }

    /// A multi-selection wins even if keyboard focus moved outside it.
    /// With no multi-selection, commands act on the focused row when present.
    pub fn context(&self) -> Vec<PathBuf> {
        if self.selected.len() <= 1
            && let Some(path) = &self.focused
        {
            return vec![path.clone()];
        }
        self.selected.clone()
    }

    pub fn click(&mut self, rows: &[Row], path: &Path, toggle: bool, range: bool) {
        let index = |target: &Path| rows.iter().position(|(p, _)| p == target);
        let Some(clicked) = index(path) else {
            // A queued click can arrive after its folder has collapsed.
            return;
        };
        if range && let Some(anchor) = self.anchor.as_deref().and_then(index) {
            // Repeated Shift moves extend or shrink from the original anchor.
            self.selected = paths(&rows[anchor.min(clicked)..=anchor.max(clicked)]);
            self.focused = Some(path.to_owned());
            return;
        }
        self.focus(path);
        if toggle {
            if let Some(i) = self.selected.iter().position(|p| p == path) {
                self.selected.remove(i);
            } else {
                self.selected.push(path.to_owned());
            }
        } else {
            self.selected = vec![path.to_owned()];
        }
    }

    pub fn menu(&mut self, path: Option<&Path>) {
        let Some(path) = path else {
            self.clear();
            return;
        };
        self.focus(path);
        if !self.selected.iter().any(|p| p == path) {
            self.selected = vec![path.to_owned()];
        }
    }

    /// Select the visible subtree under the current row's parent. Repeating
    /// this includes the parent, then widens the scope on the next invocation.
    /// Depth zero is already a resource: there is no synthetic workspace row.
    pub fn select_all(&mut self, rows: &[Row]) {
        let span = select_all_indices(rows, self.focused.as_ref(), &self.selected);
        self.selected = paths(&rows[span]);
    }

    /// Keyboard navigation moves the anchor without changing selected rows.
    pub fn focus(&mut self, path: &Path) {
        self.focused = Some(path.to_owned());
        self.anchor = Some(path.to_owned());
    }

    pub fn move_item(&mut self, old: &Path, new: &Path) {
        if old == new || old.as_os_str().is_empty() {
            return;
        }
        let collision = self.selected.iter().any(|p| p.starts_with(new));
        for path in self
            .focused
            .iter_mut()
            .chain(self.anchor.iter_mut())
            .chain(self.selected.iter_mut())
        {
            if let Ok(rest) = path.strip_prefix(old) {
                *path = if rest.as_os_str().is_empty() {
                    new.to_owned()
                } else {
                    new.join(rest)
                };
            }
        }
        if collision {
            let mut seen = HashSet::new();
            self.selected.retain(|path| seen.insert(path.clone()));
        }
    }

    /// Remove hidden or deleted rows without reordering a Ctrl selection.
    pub fn reconcile(&mut self, rows: &[Row]) {
        if rows.is_empty() {
            self.clear();
            return;
        }
        if self.focused.is_none() && self.anchor.is_none() && self.selected.is_empty() {
            return;
        }
        // Avoid building a second index of a large tree for single-row
        // selection. Index once when checking a larger group.
        let index = (self.selected.len() > 2).then(|| {
            rows.iter()
                .map(|(path, _)| path.as_path())
                .collect::<HashSet<_>>()
        });
        let hidden = |path: &Path| match &index {
            Some(visible) => !visible.contains(path),
            None => !rows.iter().any(|(p, _)| p == path),
        };
        self.selected.retain(|path| !hidden(path));
        if self.focused().is_some_and(hidden) {
            self.focused = None;
        }
        if self.anchor.as_deref().is_some_and(hidden) {
            self.anchor = None;
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

impl VirtualSelection {
    pub fn focused(&self) -> Option<&str> {
        self.focused.as_deref()
    }

    pub fn selected(&self) -> &[String] {
        &self.selected
    }

    pub fn context(&self) -> Vec<String> {
        if self.selected.len() <= 1
            && let Some(path) = &self.focused
        {
            return vec![path.clone()];
        }
        self.selected.clone()
    }

    pub fn click(&mut self, rows: &[VirtualRow], path: &str, toggle: bool, range: bool) {
        let index = |target: &str| rows.iter().position(|(p, _)| p == target);
        let Some(clicked) = index(path) else {
            return;
        };
        if range && let Some(anchor) = self.anchor.as_deref().and_then(index) {
            self.selected = virtual_paths(&rows[anchor.min(clicked)..=anchor.max(clicked)]);
            self.focused = Some(path.to_owned());
            return;
        }
        self.focus(path);
        if toggle {
            if let Some(i) = self.selected.iter().position(|p| p == path) {
                self.selected.remove(i);
            } else {
                self.selected.push(path.to_owned());
            }
        } else {
            self.selected = vec![path.to_owned()];
        }
    }

    pub fn menu(&mut self, path: Option<&str>) {
        let Some(path) = path else {
            self.clear();
            return;
        };
        self.focus(path);
        if !self.selected.iter().any(|p| p == path) {
            self.selected = vec![path.to_owned()];
        }
    }

    pub fn select_all(&mut self, rows: &[VirtualRow]) {
        let span = select_all_indices(rows, self.focused.as_ref(), &self.selected);
        self.selected = virtual_paths(&rows[span]);
    }

    pub fn focus(&mut self, path: &str) {
        self.focused = Some(path.to_owned());
        self.anchor = Some(path.to_owned());
    }

    pub fn move_item(&mut self, old: &str, new: &str, flavor: PathFlavor) {
        if old == new || old.is_empty() || new.is_empty() {
            return;
        }
        let mut changed = false;
        for path in self
            .focused
            .iter_mut()
            .chain(self.anchor.iter_mut())
            .chain(self.selected.iter_mut())
        {
            let relocated = relocated_virtual(path, old, new, flavor);
            if relocated != *path {
                *path = relocated;
                changed = true;
            }
        }
        if changed {
            let mut seen = HashSet::new();
            self.selected.retain(|path| seen.insert(path.clone()));
        }
    }

    pub fn reconcile(&mut self, rows: &[VirtualRow]) {
        if rows.is_empty() {
            self.clear();
            return;
        }
        if self.focused.is_none() && self.anchor.is_none() && self.selected.is_empty() {
            return;
        }
        let index = (self.selected.len() > 2).then(|| {
            rows.iter()
                .map(|(path, _)| path.as_str())
                .collect::<HashSet<_>>()
        });
        let hidden = |path: &str| match &index {
            Some(visible) => !visible.contains(path),
            None => !rows.iter().any(|(p, _)| p == path),
        };
        self.selected.retain(|path| !hidden(path));
        if self.focused().is_some_and(hidden) {
            self.focused = None;
        }
        if self.anchor.as_deref().is_some_and(hidden) {
            self.anchor = None;
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

fn paths(rows: &[Row]) -> Vec<PathBuf> {
    rows.iter().map(|(path, _)| path.clone()).collect()
}

fn virtual_paths(rows: &[VirtualRow]) -> Vec<String> {
    rows.iter().map(|(path, _)| path.clone()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Vec<Row> {
        [
            ("docs", 0),
            ("src", 0),
            ("src/lib", 1),
            ("src/lib/一.rs", 2),
            ("src/lib/二.rs", 2),
            ("src/main.rs", 1),
            ("srcfile", 0),
        ]
        .into_iter()
        .map(|(p, depth)| (PathBuf::from(p), depth))
        .collect()
    }

    #[test]
    fn range_is_in_display_order_and_keeps_the_anchor_when_reversing() {
        let rows = tree();
        let mut selection = Selection::default();
        selection.click(&rows, &rows[3].0, false, false);
        selection.click(&rows, &rows[0].0, false, true);
        assert_eq!(selection.selected(), paths(&rows[..=3]));
        assert_eq!(selection.focused(), Some(rows[0].0.as_path()));
        selection.click(&rows, &rows[5].0, true, true);
        assert_eq!(selection.selected(), paths(&rows[3..=5]));
        selection.click(&rows, &rows[3].0, false, true);
        assert_eq!(selection.selected(), paths(&rows[3..=3]));
        selection.focus(&rows[1].0);
        assert_eq!(selection.selected(), paths(&rows[3..=3]));
        assert_eq!(selection.context(), paths(&rows[1..=1]));
        selection.click(&rows, &rows[3].0, false, true);
        assert_eq!(selection.context(), paths(&rows[1..=3]));
    }

    #[test]
    fn toggling_off_a_row_moves_focus_but_preserves_the_remaining_order() {
        let rows = tree();
        let mut selection = Selection::default();
        for i in [6, 0, 2, 0] {
            selection.click(&rows, &rows[i].0, true, false);
        }
        assert_eq!(selection.selected(), [rows[6].0.clone(), rows[2].0.clone()]);
        assert_eq!(selection.context(), selection.selected());
        assert_eq!(selection.focused(), Some(rows[0].0.as_path()));
        selection.click(&rows, &rows[6].0, true, false);
        assert_eq!(selection.selected(), [rows[2].0.clone()]);
        assert_eq!(selection.context(), [rows[6].0.clone()]);
        selection.click(&rows, &rows[2].0, true, false);
        assert!(selection.selected().is_empty());
        assert_eq!(selection.context(), [rows[2].0.clone()]);
        selection.click(&rows, &rows[4].0, false, true);
        assert_eq!(selection.context(), paths(&rows[2..=4]));
    }

    #[test]
    fn right_click_keeps_or_replaces_a_group_and_resets_shift_anchor() {
        let rows = tree();
        let mut selection = Selection::default();
        selection.click(&rows, &rows[5].0, false, false);
        selection.click(&rows, &rows[1].0, true, false);
        selection.menu(Some(&rows[5].0));
        let snapshot = selection.context();
        assert_eq!(snapshot, [rows[5].0.clone(), rows[1].0.clone()]);
        selection.click(&rows, &rows[3].0, false, true);
        assert_eq!(selection.context(), paths(&rows[3..=5]));
        selection.menu(Some(&rows[0].0));
        assert_eq!(selection.context(), [rows[0].0.clone()]);
        selection.menu(None);
        assert!(selection.context().is_empty());
        assert!(selection.focused().is_none());
        selection.click(&rows, &rows[6].0, false, true);
        assert_eq!(selection.context(), [rows[6].0.clone()]);
        assert_eq!(snapshot, [rows[5].0.clone(), rows[1].0.clone()]);
    }

    #[test]
    fn repeated_select_all_expands_one_scope_at_a_time_including_depth_zero() {
        let rows = tree();
        let mut selection = Selection::default();
        selection.click(&rows, &rows[4].0, false, false);
        for span in [3..5, 2..5, 2..6, 1..6, 0..7, 0..7] {
            selection.select_all(&rows);
            assert_eq!(selection.selected(), paths(&rows[span]));
            assert_eq!(selection.focused(), Some(rows[4].0.as_path()));
        }
        selection.clear();
        selection.select_all(&rows);
        assert_eq!(selection.context(), paths(&rows));
        selection.select_all(&[]);
        assert!(selection.context().is_empty());
    }

    #[test]
    fn select_all_uses_focused_scope_and_checks_membership_not_just_count() {
        let rows = tree();
        let mut selection = Selection::default();
        selection.click(&rows, &rows[0].0, false, false);
        selection.click(&rows, &rows[6].0, true, false);
        selection.focus(&rows[4].0);
        selection.select_all(&rows);
        assert_eq!(selection.selected(), paths(&rows[3..=4]));
        selection.click(&rows, &rows[4].0, false, false);
        selection.click(&rows, &rows[3].0, true, false);
        selection.select_all(&rows);
        assert_eq!(selection.selected(), paths(&rows[2..=4]));
    }

    #[test]
    fn rename_follows_anchor_focus_and_children_without_matching_name_prefixes() {
        let rows = tree();
        let mut selection = Selection::default();
        selection.click(&rows, &rows[1].0, false, false);
        selection.click(&rows, &rows[6].0, false, true);
        selection.move_item(Path::new("src"), Path::new("Sources"));
        assert_eq!(selection.selected()[0].as_os_str(), "Sources");
        assert_eq!(selection.selected()[2], Path::new("Sources/lib/一.rs"));
        assert_eq!(selection.focused(), Some(Path::new("srcfile")));
        let renamed: Vec<_> = selection
            .selected()
            .iter()
            .cloned()
            .zip([0, 1, 2, 2, 1, 0])
            .collect();
        selection.click(&renamed, &renamed[2].0, false, true);
        assert_eq!(selection.selected(), paths(&renamed[..=2]));
        selection.move_item(Path::new("Sources/lib"), Path::new("Sources/tools"));
        assert_eq!(selection.focused(), Some(Path::new("Sources/tools/一.rs")));
        selection.move_item(Path::new("Sources/tools/一.rs"), Path::new("Sources/tools"));
        assert_eq!(
            selection.selected(),
            [PathBuf::from("Sources"), PathBuf::from("Sources/tools")]
        );
    }

    #[test]
    fn virtual_selection_clones_and_relocates_posix_paths_without_host_separators() {
        let rows: Vec<VirtualRow> = [
            ("/srv/src", 0),
            ("/srv/src/a\\b.rs", 1),
            ("/srv/src/aux.conf", 1),
            ("/srv/srcfile", 0),
        ]
        .into_iter()
        .map(|(p, d)| (p.to_owned(), d))
        .collect();
        let mut selection = VirtualSelection::default();
        selection.click(&rows, "/srv/src", false, false);
        selection.click(&rows, "/srv/srcfile", false, true);
        let cloned = selection.clone();
        assert_eq!(cloned, selection);
        selection.move_item("/srv/src", "/srv/app", PathFlavor::Posix);
        assert_eq!(
            selection.selected(),
            [
                "/srv/app",
                "/srv/app/a\\b.rs",
                "/srv/app/aux.conf",
                "/srv/srcfile",
            ]
        );
        selection.move_item("/srv/app/aux.conf", "/srv/app", PathFlavor::Posix);
        assert_eq!(
            selection.selected(),
            ["/srv/app", "/srv/app/a\\b.rs", "/srv/srcfile"]
        );
    }

    #[test]
    fn collapsing_prunes_hidden_items_and_late_clicks_cannot_restore_them() {
        let rows = tree();
        let mut selection = Selection::default();
        selection.click(&rows, &rows[6].0, false, false);
        selection.click(&rows, &rows[0].0, true, false);
        selection.click(&rows, &rows[4].0, true, false);
        let shown = vec![rows[0].clone(), rows[1].clone(), rows[6].clone()];
        selection.reconcile(&shown);
        assert_eq!(selection.focused(), None);
        assert_eq!(selection.context(), [rows[6].0.clone(), rows[0].0.clone()]);
        selection.click(&shown, &rows[4].0, false, false);
        assert_eq!(selection.focused(), None);
        selection.click(&rows, &rows[1].0, false, true);
        assert_eq!(selection.context(), [rows[1].0.clone()]);
        selection.reconcile(&[]);
        assert!(selection.context().is_empty());
        assert!(selection.focused().is_none());
    }

    #[test]
    fn reconciliation_is_independent_for_focus_and_anchor() {
        let rows = tree();
        let mut selection = Selection::default();
        selection.click(&rows, &rows[3].0, false, false);
        selection.click(&rows, &rows[6].0, false, true);
        selection.reconcile(&rows[5..]);
        assert_eq!(selection.focused(), Some(rows[6].0.as_path()));
        assert_eq!(selection.selected(), paths(&rows[5..]));
        selection.click(&rows, &rows[0].0, false, true);
        assert_eq!(selection.context(), [rows[0].0.clone()]);
    }

    #[test]
    fn a_large_tree_keeps_only_visible_paths_in_original_selection_order() {
        let mut rows: Vec<Row> = (0..10_000)
            .map(|i| (PathBuf::from(format!("folder-{i}")), 0))
            .collect();
        let mut selection = Selection::default();
        selection.select_all(&rows);
        let expected: Vec<_> = rows.iter().step_by(2).map(|(p, _)| p.clone()).collect();
        rows.reverse();
        selection.reconcile(&rows.into_iter().skip(1).step_by(2).collect::<Vec<_>>());
        assert_eq!(selection.selected(), expected);
    }
}
