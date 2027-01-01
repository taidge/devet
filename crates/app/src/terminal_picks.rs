//! Build terminal quick access rows without changing the active session.
use super::*;
use crate::terminal_style::TabStyle;
use std::collections::HashMap;

impl Panel {
    pub(super) fn quick_picks(&self, filter: &str, serial: u64) -> Vec<Item> {
        let tabs: Vec<_> = self
            .tabs
            .iter()
            .map(|tab| {
                let (title, description) = tab.label_pair(&self.labels);
                PickTab {
                    id: tab.id,
                    editor: tab.in_editor,
                    title,
                    description,
                    style: &tab.style,
                    exited: tab.exit.is_some(),
                    unread: tab.unread,
                }
            })
            .collect();
        picks(&tabs, &self.splits, filter, serial)
    }
}

struct PickTab<'a> {
    id: u64,
    editor: bool,
    title: String,
    description: String,
    style: &'a TabStyle,
    exited: bool,
    unread: bool,
}

impl PickTab<'_> {
    fn item(&self, number: &str, filter: &str, serial: u64) -> Option<Item> {
        let label = format!("{number}: {}", self.title);
        let highlights = highlights(&label, filter)?;
        let target = if self.editor {
            QuickTarget::Editor(self.id)
        } else {
            QuickTarget::Panel(self.id)
        };
        let mut detail = self.description.clone();
        for (show, state) in [(self.exited, "Exited"), (self.unread, "Unread")] {
            if show {
                if !detail.is_empty() {
                    detail.push_str(" · ");
                }
                detail.push_str(state);
            }
        }
        let pick = QuickPick {
            serial,
            target,
            highlights,
            color: self.style.color,
        };
        Some(Item {
            label,
            detail,
            icon: self.style.icon.clone().unwrap_or_else(|| "terminal".into()),
            action: Action::TerminalQuick(pick, QuickOp::Open),
            depth: 0,
            active: false,
        })
    }
}

fn picks(tabs: &[PickTab<'_>], splits: &[[u64; 2]], filter: &str, serial: u64) -> Vec<Item> {
    let filter: String = filter.trim().chars().flat_map(char::to_lowercase).collect();
    let indices: HashMap<_, _> = tabs
        .iter()
        .enumerate()
        .filter(|(_, tab)| !tab.editor)
        .map(|(i, tab)| (tab.id, i))
        .collect();
    let mut pairs = vec![None; tabs.len()];
    for [left, right] in splits {
        let (Some(&a), Some(&b)) = (indices.get(left), indices.get(right)) else {
            continue;
        };
        if a != b && pairs[a].is_none() && pairs[b].is_none() {
            pairs[a] = Some([a, b]);
            pairs[b] = Some([a, b]);
        }
    }

    // Number before filtering. A right pane can be far from its partner in
    // creation order, so visit the pair together in the declared side order.
    let mut items = Vec::with_capacity(tabs.len() + 2);
    let mut group = 0;
    for (i, tab) in tabs.iter().enumerate() {
        if tab.editor {
            continue;
        }
        if let Some([a, b]) = pairs[i] {
            if i != a.min(b) {
                continue;
            }
            group += 1;
            items.extend(tabs[a].item(&format!("{group}.1"), &filter, serial));
            items.extend(tabs[b].item(&format!("{group}.2"), &filter, serial));
        } else {
            group += 1;
            items.extend(tab.item(&group.to_string(), &filter, serial));
        }
    }
    for (i, tab) in tabs.iter().filter(|tab| tab.editor).enumerate() {
        items.extend(tab.item(&(i + 1).to_string(), &filter, serial));
    }
    for (target, label) in [
        (QuickTarget::New, "Create New Terminal"),
        (QuickTarget::Profile, "Create New Terminal With Profile…"),
    ] {
        let pick = QuickPick {
            serial,
            target,
            highlights: Vec::new(),
            color: None,
        };
        items.push(Item {
            label: label.into(),
            detail: String::new(),
            icon: "new".into(),
            action: Action::TerminalQuick(pick, QuickOp::Open),
            depth: 0,
            active: false,
        });
    }
    items
}

/// Prefer a contiguous hit, then allow gaps. Case conversion can expand a
/// character, so map both matches back to indices in the original label.
fn highlights(label: &str, filter: &str) -> Option<Vec<usize>> {
    if filter.is_empty() {
        return Some(Vec::new());
    }
    let mut folded = String::with_capacity(label.len());
    let mut positions = Vec::with_capacity(label.len());
    for (i, ch) in label.chars().enumerate() {
        for lower in ch.to_lowercase() {
            positions.push(i);
            folded.push(lower);
        }
    }
    let mut hits = if let Some(start) = folded.find(filter) {
        let first = folded[..start].chars().count();
        positions[first..first + filter.chars().count()].to_vec()
    } else {
        let mut chars = folded.chars().zip(positions);
        let mut hits = Vec::new();
        for wanted in filter.chars().filter(|&ch| ch != '*') {
            hits.push(chars.find(|&(ch, _)| ch == wanted)?.1);
        }
        hits
    };
    hits.dedup();
    Some(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab<'a>(id: u64, editor: bool, title: &str, style: &'a TabStyle) -> PickTab<'a> {
        PickTab {
            id,
            editor,
            title: title.into(),
            description: String::new(),
            style,
            exited: false,
            unread: false,
        }
    }

    fn pick(item: &Item) -> &QuickPick {
        assert!(!item.active);
        let Action::TerminalQuick(pick, QuickOp::Open) = &item.action else {
            panic!("Expected a terminal quick access row")
        };
        pick
    }

    #[test]
    fn nonadjacent_split_precedes_editors_and_keeps_numbers_after_filtering() {
        let style = TabStyle::default();
        let tabs = [
            tab(81, true, "编译 Alpha", &style),
            tab(8, false, "编译 Alpha", &style),
            tab(25, false, "Other", &style),
            tab(6, true, "Other", &style),
            tab(39, false, "编译 Alpha", &style),
        ];
        let splits = [[8, 39]];
        let all = picks(&tabs, &splits, "", 12);
        let labels: Vec<_> = all.iter().map(|row| row.label.as_str()).collect();
        assert_eq!(
            labels,
            [
                "1.1: 编译 Alpha",
                "1.2: 编译 Alpha",
                "2: Other",
                "1: 编译 Alpha",
                "2: Other",
                "Create New Terminal",
                "Create New Terminal With Profile…",
            ]
        );
        let rows = picks(&tabs, &splits, "编aP", 13);
        assert_eq!(rows.len(), 5);
        assert_eq!(pick(&rows[0]).target, QuickTarget::Panel(8));
        assert_eq!(pick(&rows[1]).target, QuickTarget::Panel(39));
        assert_eq!(pick(&rows[2]).target, QuickTarget::Editor(81));
        assert_eq!(pick(&rows[1]).highlights, [5, 8, 10]);
        assert_eq!(pick(&rows[2]).highlights, [3, 6, 8]);
        assert!(rows.iter().all(|item| pick(item).serial == 13));
        let right = picks(&tabs, &splits, "1.2", 14);
        assert_eq!(right.len(), 3);
        assert_eq!(pick(&right[0]).target, QuickTarget::Panel(39));
        assert_eq!(pick(&right[0]).highlights, [0, 1, 2]);
        let other = picks(&tabs, &splits, "OTHER", 15);
        assert_eq!(other[0].label, "2: Other");
        assert_eq!(other[1].label, "2: Other");
    }

    #[test]
    fn search_only_the_displayed_label_and_keep_the_appearance_and_status() {
        let style = TabStyle {
            icon: Some("rust".into()),
            color: Some("Blue"),
            ..Default::default()
        };
        let mut session = tab(50, false, "İ🐚 ÉCHO", &style);
        session.description = "Project".into();
        session.exited = true;
        session.unread = true;
        let tabs = [session];
        let rows = picks(&tabs, &[], "İ🐚 é", 42);
        let item = &rows[0];
        assert_eq!(item.icon, "rust");
        assert_eq!(item.detail, "Project · Exited · Unread");
        assert_eq!(pick(item).color, Some("Blue"));
        assert_eq!(pick(item).highlights, [3, 4, 5, 6]);
        for filter in ["rust", "Project", "Blue", "Exited", "Unread"] {
            let rows = picks(&tabs, &[], filter, 43);
            assert_eq!(rows.len(), 2);
            assert_eq!(pick(&rows[0]).target, QuickTarget::New);
            assert_eq!(pick(&rows[1]).target, QuickTarget::Profile);
        }
    }

    #[test]
    fn stale_pairs_do_not_hide_surviving_tabs_or_duplicate_editors() {
        let style = TabStyle::default();
        let tabs = [
            tab(3, false, "Bash", &style),
            tab(4, false, "Pwsh", &style),
            tab(5, true, "Cmd", &style),
        ];
        let rows = picks(&tabs, &[[3, 9], [5, 4]], "", 2);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].label, "1: Bash");
        assert_eq!(rows[1].label, "2: Pwsh");
        assert_eq!(rows[2].label, "1: Cmd");
        assert_eq!(rows[0].icon, "terminal");
        assert_eq!(pick(&rows[2]).target, QuickTarget::Editor(5));
    }

    #[test]
    fn contiguous_hits_win_and_an_empty_panel_only_offers_creation() {
        assert_eq!(highlights("1: a beta ab", "ab"), Some(vec![10, 11]));
        assert_eq!(highlights("1: 甲乙丙", "甲*丙"), Some(vec![3, 5]));
        let panel = Panel::default();
        let rows = panel.quick_picks("no match", 92);
        assert!(panel.tabs.is_empty());
        assert_eq!(rows.len(), 2);
        assert_eq!(pick(&rows[0]).target, QuickTarget::New);
        assert_eq!(pick(&rows[1]).target, QuickTarget::Profile);
        assert!(
            rows.iter()
                .all(|row| pick(row).serial == 92 && pick(row).highlights.is_empty())
        );
    }
}
