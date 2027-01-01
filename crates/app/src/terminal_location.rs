//! Session location and split membership.
use super::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Group {
    Panel,
    Left,
    Right,
}

impl Group {
    fn new(in_editor: bool, side_editor: bool) -> Self {
        match (in_editor, side_editor) {
            (false, _) => Self::Panel,
            (true, false) => Self::Left,
            (true, true) => Self::Right,
        }
    }

    pub(super) fn of(tab: &Session) -> Self {
        Self::new(tab.in_editor, tab.side_editor)
    }
}

/// One ordered history supports both per-group MRU and the last editor
/// visited across groups. A restart replaces its generation in place.
#[derive(Default)]
pub(super) struct Recent(Vec<(u64, Group)>);

impl Recent {
    pub(super) fn focus(&mut self, id: u64, group: Group) {
        self.forget(id);
        self.0.push((id, group));
    }

    pub(super) fn forget(&mut self, id: u64) {
        self.0.retain(|&(other, _)| other != id);
    }

    pub(super) fn replace(&mut self, old: u64, new: u64) {
        for (id, _) in &mut self.0 {
            if *id == old {
                *id = new;
                return;
            }
        }
    }

    pub(super) fn order(&self) -> impl DoubleEndedIterator<Item = u64> + '_ {
        self.0.iter().map(|&(id, _)| id)
    }

    fn latest(&self, group: Group) -> Option<u64> {
        self.0
            .iter()
            .rev()
            .find_map(|&(id, g)| (g == group).then_some(id))
    }

    fn latest_group(&self) -> Option<Group> {
        self.0.last().map(|&(_, group)| group)
    }

    pub(super) fn preferred_editor(&self, left: bool, right: bool) -> Option<Group> {
        self.0.iter().rev().find_map(|&(_, group)| match group {
            Group::Left if left => Some(group),
            Group::Right if right => Some(group),
            _ => None,
        })
    }
}

fn cycle_index(
    active: usize,
    n: usize,
    previous: bool,
    eligible: impl Fn(usize) -> bool,
) -> Option<usize> {
    (1..n)
        .map(|offset| (active + if previous { n - offset } else { offset }) % n)
        .find(|&index| eligible(index))
}

/// The editor and bottom tool are independent. Only the legacy editor-only
/// layout uses "terminal" as a placeholder when no bottom tool is visible.
pub(super) fn editor_provider<'a>(
    current: &'a str,
    fallback: &'a str,
    closing_last: bool,
) -> &'a str {
    match current {
        "terminal" => fallback,
        "" if !closing_last => "terminal",
        other => other,
    }
}

impl Panel {
    pub(super) fn set_editor_location(&mut self, in_editor: bool) {
        self.set_editor_group(in_editor, false);
    }

    pub(super) fn set_editor_group(&mut self, in_editor: bool, side_editor: bool) {
        let group = Group::new(in_editor, side_editor);
        if self.current().is_none_or(|tab| Group::of(tab) == group) {
            return;
        }
        let before = self.visible_ids();
        self.reset_gesture();
        if let Some(pair) = self.pair() {
            let peer = pair[1 - self.side()];
            self.splits.retain(|p| *p != pair);
            // The remaining pane is the panel to return to after this move.
            self.locations.focus(peer, Group::Panel);
        }
        let tab = &mut self.tabs[self.active];
        tab.in_editor = in_editor;
        tab.side_editor = group == Group::Right;
        tab.term.set_palette(self.themes.at(in_editor));
        tab.mouse.reset_wheel();
        tab.zoom_remainder = 0.;
        tab.unread = false;
        self.locations.focus(tab.id, group);
        self.open_group(group);
        self.close_empty_groups();
        self.reconcile_slots(before);
    }

    pub(super) fn open_group(&mut self, group: Group) {
        match group {
            Group::Panel => self.panel_open = true,
            Group::Left => self.editor_open = true,
            Group::Right => self.side_editor_open = true,
        }
    }

    fn close_empty_groups(&mut self) {
        self.panel_open &= self.locations.latest(Group::Panel).is_some();
        self.editor_open &= self.locations.latest(Group::Left).is_some();
        self.side_editor_open &= self.locations.latest(Group::Right).is_some();
    }

    pub(super) fn recent_index(&self, group: Group) -> Option<usize> {
        let id = self.locations.latest(group)?;
        let matches = |tab: &Session| tab.id == id && Group::of(tab) == group;
        if self.current().is_some_and(matches) {
            return Some(self.active);
        }
        self.tabs.iter().position(matches)
    }

    pub(super) fn select_panel(&mut self) -> bool {
        let Some(index) = self.recent_index(Group::Panel) else {
            return false;
        };
        self.select(index);
        true
    }

    /// A different tool took focus. Route terminal-only operations to an
    /// existing visible slot without forgetting the user's last target.
    pub(super) fn select_fallback(&mut self, index: usize) {
        if index == self.active || !(0..TERM_SIDES).any(|side| self.visible(side) == Some(index)) {
            return;
        }
        self.reset_gesture();
        self.active = index;
        self.tabs[index].unread = false;
    }

    pub(super) fn last_terminal_index(&self) -> Option<usize> {
        self.recent_index(self.locations.latest_group()?)
    }

    pub(super) fn cycle_location(&mut self, previous: bool) {
        let Some(current) = self.current() else {
            return;
        };
        let group = Group::of(current);
        let index = cycle_index(self.active, self.tabs.len(), previous, |index| {
            Group::of(&self.tabs[index]) == group
        });
        if let Some(index) = index {
            self.select(index);
        }
    }

    pub(super) fn close_editor(&mut self, id: u64) -> bool {
        self.close_session(id, true)
    }

    pub(super) fn close_session(&mut self, id: u64, editor: bool) -> bool {
        let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.id == id && tab.in_editor == editor)
        else {
            return false;
        };
        let closed = self.detach_session(index);
        self.close_detached(closed);
        true
    }

    /// Remove the window's ownership and repair its layout. The caller either
    /// closes the PTY or moves this exact session into another window.
    pub(super) fn detach_session(&mut self, index: usize) -> Session {
        let id = self.tabs[index].id;
        let before = self.visible_ids();
        let active = self.active == index;
        let group = Group::of(&self.tabs[index]);
        let pair = self.splits.iter().find(|p| p.contains(&id)).copied();
        if active || self.pair().is_some_and(|p| p.contains(&id)) {
            self.reset_gesture();
        }
        // Closing the displayed tab of an unfocused location should still
        // reveal its peer or previous tab, without moving keyboard focus.
        if let Some([left, right]) = pair {
            self.splits.retain(|p| !p.contains(&id));
            if self.locations.latest(Group::Panel) == Some(id) {
                self.locations
                    .focus(if left == id { right } else { left }, Group::Panel);
            }
        }
        let closed = self.tabs.remove(index);
        self.forget_session(id);
        self.close_empty_groups();
        if active {
            self.active = self
                .recent_index(group)
                .or_else(|| self.preferred_editor_index())
                .or_else(|| self.panel_index())
                // When no surface remains visible, keep a valid generation
                // for an explicit reopen without revealing a hidden group.
                .or_else(|| self.recent_index(self.locations.latest_group()?))
                .unwrap_or_default();
            if let Some(tab) = self.tabs.get(self.active) {
                self.locations.focus(tab.id, Group::of(tab));
            }
        } else if index < self.active {
            self.active -= 1;
        }
        self.reconcile_slots(before);
        closed
    }

    pub(super) fn close_current(&mut self) {
        if let Some(tab) = self.current() {
            self.close_session(tab.id, tab.in_editor);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Group::{Left, Panel as Bottom, Right};
    use super::*;

    #[test]
    fn editor_commands_keep_the_bottom_provider_even_after_the_last_close() {
        for provider in ["problems", "tasks", "debugConsole", "inspect"] {
            assert_eq!(editor_provider(provider, "terminal", false), provider);
            assert_eq!(editor_provider(provider, "terminal", true), provider);
            assert_eq!(editor_provider(provider, "", true), provider);
        }
        assert_eq!(editor_provider("", "terminal", false), "terminal");
        assert_eq!(editor_provider("", "terminal", true), "");
        assert_eq!(editor_provider("terminal", "terminal", true), "terminal");
        assert_eq!(editor_provider("terminal", "", true), "");
    }

    #[test]
    fn looking_up_an_editor_fallback_keeps_the_last_explicit_focus_target() {
        let mut recent = Recent::default();
        recent.focus(10, Left);
        recent.focus(11, Right);
        recent.focus(12, Bottom);
        assert_eq!(recent.preferred_editor(true, true), Some(Right));
        assert_eq!(recent.latest_group(), Some(Bottom));
        recent.focus(10, Left);
        assert_eq!(recent.preferred_editor(false, true), Some(Right));
        assert_eq!(recent.latest_group(), Some(Left));
        recent.replace(10, 22);
        assert_eq!(recent.latest(Left), Some(22));
        recent.forget(22);
        assert_eq!(recent.latest_group(), Some(Bottom));
    }

    #[test]
    fn focus_survives_moves_and_retires_only_the_old_generation() {
        let mut recent = Recent::default();
        recent.focus(11, Bottom);
        recent.focus(12, Bottom);
        recent.focus(11, Bottom);
        recent.focus(13, Left);
        assert_eq!(recent.latest(Bottom), Some(11));
        recent.focus(11, Left);
        assert_eq!(recent.latest(Bottom), Some(12));
        assert_eq!(recent.latest(Left), Some(11));
        recent.forget(11);
        recent.focus(14, Left);
        recent.forget(11);
        assert_eq!(recent.latest(Left), Some(14));
        recent.focus(14, Bottom);
        assert_eq!(recent.latest(Left), Some(13));
        recent.forget(14);
        recent.forget(12);
        assert_eq!(recent.latest(Bottom), None);
    }

    #[test]
    fn restarts_and_background_closes_keep_both_locations_independent() {
        let mut recent = Recent::default();
        recent.focus(1, Bottom);
        recent.focus(2, Bottom);
        recent.focus(3, Left);
        recent.focus(4, Left);
        recent.replace(2, 5);
        recent.forget(2);
        assert_eq!(recent.latest(Bottom), Some(5));
        assert_eq!(recent.latest(Left), Some(4));
        recent.replace(4, 6);
        recent.forget(4);
        recent.forget(1);
        assert_eq!(recent.latest(Bottom), Some(5));
        assert_eq!(recent.latest(Left), Some(6));
        recent.focus(6, Bottom);
        assert_eq!(recent.latest(Left), Some(3));
        recent.focus(6, Left);
        assert_eq!(recent.latest(Bottom), Some(5));
        recent.forget(6);
        assert_eq!(recent.latest(Left), Some(3));
    }

    #[test]
    fn sidebar_moves_keep_one_generation_in_one_group_and_preserve_preference() {
        let mut recent = Recent::default();
        recent.focus(1, Left);
        recent.focus(2, Right);
        recent.focus(3, Left);
        recent.focus(4, Right);
        recent.focus(5, Bottom);
        assert_eq!(recent.preferred_editor(true, true), Some(Right));
        assert_eq!(recent.preferred_editor(true, false), Some(Left));
        assert_eq!(recent.preferred_editor(false, true), Some(Right));
        assert_eq!(recent.preferred_editor(false, false), None);
        recent.replace(4, 6);
        recent.forget(4);
        assert_eq!(recent.latest(Right), Some(6));
        assert_eq!(recent.latest(Left), Some(3));
        recent.focus(6, Left);
        assert_eq!(recent.preferred_editor(true, true), Some(Left));
        assert_eq!(recent.latest(Right), Some(2));
        recent.focus(6, Bottom);
        assert_eq!(recent.latest(Left), Some(3));
        assert_eq!(recent.latest(Bottom), Some(6));
        recent.forget(3);
        assert_eq!(recent.preferred_editor(true, true), Some(Right));
        recent.forget(2);
        assert_eq!(recent.preferred_editor(false, true), None);
        assert_eq!(recent.latest(Left), Some(1));
        assert_eq!(Group::new(false, true), Bottom);
        assert_eq!(Group::new(true, false), Left);
        assert_eq!(Group::new(true, true), Right);
    }

    #[test]
    fn cycle_wraps_in_tab_order_within_one_location() {
        let editors = [Bottom, Left, Bottom, Left, Bottom, Right, Right];
        let next = |index: usize, previous| {
            cycle_index(index, editors.len(), previous, |i| {
                editors[i] == editors[index]
            })
        };
        assert_eq!(next(4, false), Some(0));
        assert_eq!(next(0, true), Some(4));
        assert_eq!(next(0, false), Some(2));
        assert_eq!(next(1, true), Some(3));
        assert_eq!(next(3, false), Some(1));
        assert_eq!(next(5, true), Some(6));
        assert_eq!(next(6, false), Some(5));
        assert_eq!(cycle_index(2, 4, false, |i| i == 2), None);
        assert_eq!(cycle_index(0, 0, true, |_| true), None);
    }

    #[test]
    fn side_editor_and_panel_split_invalidate_only_their_own_geometry() {
        let mut panel = Panel::default();
        let measured = [
            Some((1, false)),
            Some((2, false)),
            Some((3, true)),
            Some((4, true)),
        ];
        panel.measured = measured;
        let mut before = [None; TERM_SIDES];
        before[SIDE_EDITOR] = Some(4);
        panel.reconcile_slots(before);
        assert_eq!(panel.measured, [measured[0], measured[1], None, None]);

        panel.measured = measured;
        before = [None; TERM_SIDES];
        before[1] = Some(2);
        panel.reconcile_slots(before);
        assert_eq!(panel.measured, [None, None, measured[2], measured[3]]);

        // A document replacing a left terminal leaves the right grid intact.
        panel.measured = measured;
        before = [None; TERM_SIDES];
        before[EDITOR_SIDE] = Some(3);
        panel.reconcile_slots(before);
        assert_eq!(
            panel.measured,
            [measured[0], measured[1], None, measured[3]]
        );
    }

    #[test]
    fn closing_the_last_visible_editor_never_reopens_a_hidden_panel() {
        let mut panel = Panel::default();
        panel.locations.focus(1, Bottom);
        panel.locations.focus(2, Left);
        panel.locations.focus(3, Right);
        panel.open_group(Right);
        panel.locations.forget(3);
        panel.close_empty_groups();
        assert!(!panel.panel_open && !panel.editor_open && !panel.side_editor_open);
        assert_eq!(panel.locations.latest(Bottom), Some(1));
        assert_eq!(panel.locations.latest(Left), Some(2));
        panel.open_group(Left);
        panel.open_group(Bottom);
        panel.close_empty_groups();
        assert!(panel.panel_open && panel.editor_open && !panel.side_editor_open);
    }

    #[test]
    fn stale_actions_never_start_or_reopen_a_terminal() {
        let mut panel = Panel::default();
        panel.select(0);
        panel.select_fallback(usize::MAX);
        assert_eq!(panel.last_terminal_index(), None);
        assert_eq!(panel.active, 0);
        panel.set_editor_location(true);
        panel.set_editor_group(true, true);
        panel.cycle_location(true);
        panel.close_current();
        assert!(!panel.select_panel());
        assert!(!panel.close_editor(17));
        assert!(panel.current().is_none());
        assert!(!panel.split());
        assert_eq!(panel.visible_ids(), [None; TERM_SIDES]);
        assert_eq!(panel.visible(TERM_SIDES), None);
        assert_eq!(panel.panel_pair(), None);
        assert_eq!(panel.preferred_editor_index(), None);
        assert_eq!(panel.side_editor_index(), None);
        assert!(!panel.panel_open && !panel.editor_open && !panel.side_editor_open);
    }
}
