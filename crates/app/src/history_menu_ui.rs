//! Native context menus follow the lifetime of a particular virtual row.
use super::*;
use crate::app::HistoryCommand as Command;
use glory::render::{Change, Patch};
use std::sync::atomic::{AtomicU64, Ordering};

type Entry = (Command, &'static str);

fn entries(action: &Git, icon: &str) -> Vec<Entry> {
    use Command::*;
    let toggle = if icon.ends_with("-open") {
        (Collapse, "Collapse")
    } else {
        (Expand, "Expand")
    };
    match action {
        Git::HistoryEntry(..)
            if matches!(icon, "commit" | "commit-open" | "merge" | "merge-open") =>
        {
            vec![
                (Changes, "Open Changes"),
                (Files, "View Changed Files"),
                toggle,
                (BranchFrom, "Create Branch Here…"),
                (CreateTag, "Create Tag Here…"),
                (CheckoutDetached, "Checkout Detached…"),
                (Merge, "Merge into Current…"),
                (Rebase, "Rebase onto…"),
                (CherryPick, "Cherry-pick Commit…"),
                (CopyId, "Copy Commit ID"),
                (CopySubject, "Copy Commit Subject"),
            ]
        }
        Git::HistoryFolder(_, _, false) => {
            vec![(Diff, "Open Changes"), toggle, (CopyPath, "Copy Path")]
        }
        Git::HistoryEntry(..) | Git::HistoryInline { .. } | Git::RangeInline { .. } => vec![
            (
                Open,
                if icon == "D" {
                    "Open File Before Deletion"
                } else {
                    "Open File"
                },
            ),
            (Diff, "Open Changes"),
            (CopyPath, "Copy Path"),
        ],
        _ => Vec::new(),
    }
}

// The native window yields keyboard and pointer events to a single SCM menu.
// Graph and reference rows can be mounted at the same time.
pub(super) fn next_menu_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub(super) fn release(owner: Cage<Option<u64>>, id: u64) {
    // A late dismissal or recycling of the old slot must not close its successor.
    if owner
        .try_with_untracked(|current| *current == Some(id))
        .unwrap_or(false)
    {
        let _ = owner.try_revise(|current| *current = None);
    }
}

pub(super) fn fit_target(scope: &Scope, target: Node, height: f64) -> glory::ui::Result {
    // Sapid creates a Group for its keyboard/pointer target. Keep the target
    // at the same pitch as the row for scrolling and hit testing.
    let node = target.get_untracked().ok_or(glory::ui::Error::Gone)?;
    let style = Style::new()
        .display(glory::style::Display::Flex)
        .flex_direction(glory::style::FlexDirection::Column)
        .height(Length::Px(height))
        .width(Length::Percent(100.))
        .min_width(Length::Px(0.))
        .shrink(0.);
    scope.patch(node, Patch::Style(Change::Set(style)))?;
    Ok(())
}

type Branch = (String, Command);

// Bound both levels independently so a popular commit cannot exceed Sapid's
// per-level budget. Keep the original reference indices in the commands.
fn branch_groups(entries: &[Branch]) -> [Vec<Branch>; 2] {
    const LIMIT: usize = sapid::menu::MAX_MENU_LEVEL_ITEMS;
    let mut groups = [Vec::new(), Vec::new()];
    for (label, command) in entries {
        let index = match command {
            Command::Switch(_) => 0,
            Command::Delete(_) => 1,
            _ => continue,
        };
        let group = &mut groups[index];
        if group.len() <= LIMIT {
            group.push((label.replace(char::is_control, "�"), *command));
        }
    }
    for (group, (label, command)) in groups.iter_mut().zip([
        ("Browse All Branches…", Command::BrowseSwitch),
        ("Browse All Merged Branches…", Command::BrowseDelete),
    ]) {
        if group.len() > LIMIT {
            group.truncate(LIMIT - 1);
            group.push((label.to_owned(), command));
        }
    }
    groups
}

impl ScmUi {
    pub(super) fn history_context_row(
        self,
        item: Item,
        send: impl Fn(Action) + Clone + 'static,
    ) -> impl Widget {
        glory::ui::widget(move |scope| {
            let row = self.history_row(item.clone(), send.clone());
            let Action::Scm(action) = &item.action else {
                return row.show_in(scope);
            };
            let entries = entries(action, &item.icon);
            if entries.is_empty() {
                return row.show_in(scope);
            }
            // Neither a commit index nor a slot uniquely identifies a mounted menu.
            let id = next_menu_id();
            let owner = self.history_menu;
            let target = scope.cage(None);
            let mut menu = sapid::context_menu(format!("history-{id}"))
                .unstyled()
                .class("history-menu")
                .name("Git History")
                .target_name(format!(
                    "Actions for {}",
                    item.label.replace(char::is_control, "�")
                ))
                .target_ref(target)
                .target(row)
                .open(scope.bond(move || owner.get() == Some(id)))
                .on_open_change(move |open| {
                    if open {
                        set(owner, Some(id));
                    } else {
                        release(owner, id);
                    }
                });
            let entry = |key: String, command: Command, label: String| {
                let send = send.clone();
                let action = action.clone();
                sapid::menu_item(key)
                    .unstyled()
                    .class("history-menu-item")
                    .label(label.clone())
                    .name(label)
                    .on_activate(move || {
                        if owner.get_untracked() == Some(id) {
                            send(Action::HistoryMenu(action.clone(), command));
                        }
                    })
            };
            for (command, label) in entries {
                // File rows can share the same HistoryEntry index, never its refs.
                if command == Command::BranchFrom
                    && let Git::HistoryEntry(_, index) = action
                {
                    menu = menu.separator("references");
                    let groups = self.history_branch_menus.with_untracked(|rows| {
                        rows.get(*index)
                            .map(|refs| branch_groups(refs))
                            .unwrap_or_default()
                    });
                    for (branches, (key, title)) in groups
                        .into_iter()
                        .zip([("switch", "Switch Branch"), ("delete", "Delete Branch")])
                    {
                        if branches.is_empty() {
                            continue;
                        }
                        let mut submenu = sapid::menu_submenu(key)
                            .unstyled()
                            .class("history-menu-item history-menu-branch")
                            .label(title)
                            .width(282.)
                            .right_section(
                                text()
                                    .class("glyph history-menu-arrow")
                                    .content(glyph("collapsed")),
                            );
                        for (slot, (label, command)) in branches.into_iter().enumerate() {
                            let name = format!("{title} · {label}");
                            submenu = submenu.item(
                                entry(format!("{key}-{slot}"), command, label)
                                    .name(name)
                                    .class("history-menu-item history-menu-ref"),
                            );
                        }
                        menu = menu.submenu(submenu);
                    }
                }
                if matches!(command, Command::CopyId | Command::CopyPath) {
                    menu = menu.separator("clipboard");
                }
                menu = menu.item(entry(format!("{command:?}"), command, label.to_owned()));
            }
            menu.show_in(scope)?;
            scope.on_cleanup(move || release(owner, id))?;
            fit_target(scope, target, history_virtual_ui::PITCH)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{
        ContextPoint, ContextSource, DismissReason, Event, LayerPlacement, MenuCommand, Props,
    };

    fn item(label: &str, icon: &str, action: Git) -> Item {
        Item {
            icon: icon.into(),
            label: label.into(),
            detail: "detail".into(),
            depth: 0,
            active: false,
            action: Action::Scm(action),
        }
    }

    fn named(app: &glory::App, name: &str) -> NodeId {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return id;
            }
            stack.extend_from_slice(&node.children);
        }
        panic!("missing {name}")
    }

    fn trigger(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            let view = node.descriptor.view();
            if matches!(view.props, Props::Button(_)) && view.name.as_deref() == Some(name) {
                return Some(id);
            }
            stack.extend_from_slice(&node.children);
        }
        None
    }

    fn open(app: &glory::App, label: &str, from: NodeId, source: ContextSource) {
        let target = named(app, &format!("Actions for {label}"));
        assert!(
            app.dispatch(
                target,
                Event::ContextMenu {
                    from,
                    point: ContextPoint { x: 90., y: 124. },
                    source,
                }
            )
            .unwrap()
        );
        app.flush().unwrap();
    }

    #[test]
    fn context_activation_dismissal_and_regular_press_are_independent() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let action = Git::HistoryEntry(5, 17);
        set(
            ui.history_rows,
            vec![item("Merge", "merge-open", action.clone())],
        );
        app.mount(ui.history_items(move |a| events.revise(|calls| calls.push(a))))
            .unwrap();
        let main = named(&app, "Merge · detail");
        let panel = named(&app, "Git History");
        let hidden = || {
            app.tree()
                .node(panel)
                .unwrap()
                .descriptor
                .view()
                .semantics
                .as_ref()
                .unwrap()
                .hidden
        };
        assert!(hidden());
        open(&app, "Merge", main, ContextSource::Pointer);
        assert!(ui.history_menu.get_untracked().is_some() && !hidden());
        assert_eq!(
            app.tree()
                .node(panel)
                .unwrap()
                .descriptor
                .view()
                .semantics
                .as_ref()
                .unwrap()
                .layer
                .as_ref()
                .unwrap()
                .placement,
            LayerPlacement::ContextPoint(ContextPoint { x: 90., y: 124. })
        );
        app.dispatch(panel, Event::Dismiss(DismissReason::Escape))
            .unwrap();
        app.flush().unwrap();
        assert!(hidden() && ui.history_menu.get_untracked().is_none());
        assert!(events.get_untracked().is_empty());
        app.dispatch(main, Event::Activate).unwrap();
        open(&app, "Merge", main, ContextSource::Keyboard);
        app.dispatch(named(&app, "Collapse"), Event::Activate)
            .unwrap();
        app.flush().unwrap();
        assert!(hidden() && ui.history_menu.get_untracked().is_none());
        assert!(
            events.get_untracked()
                == [
                    Action::Scm(action.clone()),
                    Action::HistoryMenu(action, Command::Collapse),
                ]
        );
    }

    #[test]
    fn create_commands_capture_the_graph_row_including_the_commit_view() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let target = Git::HistoryEntry(4, 12);
        set(
            ui.history_rows,
            vec![item("HEAD", "commit", target.clone())],
        );
        app.mount(ui.history_items(move |a| events.revise(|calls| calls.push(a))))
            .unwrap();
        for (label, cmd) in [
            ("Create Branch Here…", Command::BranchFrom),
            ("Create Tag Here…", Command::CreateTag),
            ("Checkout Detached…", Command::CheckoutDetached),
            ("Merge into Current…", Command::Merge),
            ("Rebase onto…", Command::Rebase),
            ("Cherry-pick Commit…", Command::CherryPick),
        ] {
            open(
                &app,
                "HEAD",
                named(&app, "HEAD · detail"),
                ContextSource::Pointer,
            );
            app.dispatch(named(&app, label), Event::Activate).unwrap();
            app.flush().unwrap();
            assert!(ui.history_menu.get_untracked().is_none());
            assert!(
                events.get_untracked().last() == Some(&Action::HistoryMenu(target.clone(), cmd))
            );
        }
    }

    #[test]
    fn recycling_closes_only_the_retiring_menu_and_updates_inline_identity() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let file = |token| Git::HistoryInline {
            view: 1,
            commit: 0,
            token,
            file: 47,
            open: true,
        };
        set(
            ui.history_rows,
            vec![
                item("parent", "commit", Git::HistoryEntry(1, 0)),
                item("gone.rs", "D", file(10)),
            ],
        );
        app.mount(ui.history_items(move |a| events.revise(|calls| calls.push(a))))
            .unwrap();
        let request = |label| {
            open(
                &app,
                label,
                named(&app, &format!("Actions for {label}")),
                ContextSource::Keyboard,
            )
        };
        request("parent");
        let first = ui.history_menu.get_untracked().unwrap();
        request("gone.rs");
        let second = ui.history_menu.get_untracked().unwrap();
        assert_ne!(first, second);
        ui.history_rows
            .revise(|rows| rows[0].icon = "commit-open".into());
        app.flush().unwrap();
        assert_eq!(ui.history_menu.get_untracked(), Some(second));
        let old = named(&app, "Open File Before Deletion");
        ui.history_rows
            .revise(|rows| rows[1].action = Action::Scm(file(11)));
        app.flush().unwrap();
        assert_eq!(ui.history_menu.get_untracked(), None);
        assert!(!app.dispatch(old, Event::Activate).unwrap());
        request("gone.rs");
        assert_ne!(ui.history_menu.get_untracked(), Some(second));
        app.dispatch(named(&app, "Open File Before Deletion"), Event::Activate)
            .unwrap();
        assert!(events.get_untracked() == [Action::HistoryMenu(file(11), Command::Open)]);
        request("parent");
        set(ui.history_rows, Vec::new());
        app.flush().unwrap();
        assert_eq!(ui.history_menu.get_untracked(), None);
    }

    #[test]
    fn a_range_file_menu_sends_the_full_comparison_identity() {
        use crate::git::divergence::Direction::Incoming;
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let action = Git::RangeInline {
            view: 88,
            direction: Incoming,
            token: 216,
            file: 73,
            open: false,
        };
        set(
            ui.history_rows,
            vec![
                item(
                    "Incoming Changes",
                    "incoming-open",
                    Git::Divergence(88, Incoming),
                ),
                item("changed.rs", "R", action.clone()),
            ],
        );
        app.mount(ui.history_items(move |a| events.revise(|calls| calls.push(a))))
            .unwrap();
        let primary = named(&app, "Diff · Incoming Changes · detail");
        for (label, command) in [
            ("Open File", Command::Open),
            ("Open Changes", Command::Diff),
            ("Copy Path", Command::CopyPath),
        ] {
            open(&app, "changed.rs", primary, ContextSource::Pointer);
            app.dispatch(named(&app, label), Event::Activate).unwrap();
            app.flush().unwrap();
            assert!(ui.history_menu.get_untracked().is_none());
            assert!(
                events.get_untracked().last()
                    == Some(&Action::HistoryMenu(action.clone(), command))
            );
        }
    }

    #[test]
    fn branch_submenus_use_the_commits_reference_indices_and_retire_with_the_row() {
        let app = glory::App::memory();
        let ui = ScmUi::new(app.scope());
        let events = app.scope().cage(Vec::new());
        let action = Git::HistoryEntry(9, 1);
        set(
            ui.history_branch_menus,
            vec![
                vec![("wrong".into(), Command::Switch(1))],
                vec![
                    ("topic/界面".into(), Command::Switch(3)),
                    ("topic/界面".into(), Command::Delete(3)),
                    ("origin/topic · remote".into(), Command::Switch(8)),
                ],
            ],
        );
        set(
            ui.history_rows,
            vec![item("Merge", "merge-open", action.clone())],
        );
        app.mount(ui.history_items(move |a| events.revise(|calls| calls.push(a))))
            .unwrap();
        let main = named(&app, "Merge · detail");
        let switch = trigger(&app, "Switch Branch").unwrap();
        let delete = trigger(&app, "Delete Branch").unwrap();
        assert!(trigger(&app, "Switch Branch · wrong").is_none());
        assert!(trigger(&app, "Delete Branch · origin/topic · remote").is_none());
        open(&app, "Merge", main, ContextSource::Keyboard);
        app.dispatch(
            switch,
            Event::Menu {
                from: switch,
                command: MenuCommand::Open,
            },
        )
        .unwrap();
        app.flush().unwrap();
        let remote = named(&app, "Switch Branch · origin/topic · remote");
        app.dispatch(remote, Event::Activate).unwrap();
        app.flush().unwrap();
        assert_eq!(ui.history_menu.get_untracked(), None);

        open(&app, "Merge", main, ContextSource::Pointer);
        app.dispatch(delete, Event::Activate).unwrap();
        app.flush().unwrap();
        let local = named(&app, "Delete Branch · topic/界面");
        app.dispatch(local, Event::Activate).unwrap();
        app.flush().unwrap();
        assert_eq!(ui.history_menu.get_untracked(), None);
        assert!(
            events.get_untracked()
                == [
                    Action::HistoryMenu(action.clone(), Command::Switch(8)),
                    Action::HistoryMenu(action.clone(), Command::Delete(3)),
                ]
        );

        open(&app, "Merge", main, ContextSource::Pointer);
        app.dispatch(delete, Event::Activate).unwrap();
        app.flush().unwrap();
        set(ui.history_rows, vec![item("file.rs", "M", action)]);
        app.flush().unwrap();
        assert_eq!(ui.history_menu.get_untracked(), None);
        assert!(!app.dispatch(local, Event::Activate).unwrap());
        assert!(trigger(&app, "Switch Branch").is_none());
        assert!(trigger(&app, "Delete Branch").is_none());
        assert_eq!(events.get_untracked().len(), 2);
    }

    #[test]
    fn long_branch_lists_preserve_exact_budget_and_offer_access_to_the_remainder() {
        let limit = sapid::menu::MAX_MENU_LEVEL_ITEMS;
        let mut rows = (0..limit)
            .flat_map(|i| {
                [
                    (format!("a/{i}"), Command::Switch(2 * i)),
                    (format!("a/{i}"), Command::Delete(2 * i)),
                ]
            })
            .collect::<Vec<_>>();
        let [switch, delete] = branch_groups(&rows);
        assert_eq!(switch.last().unwrap().1, Command::Switch(2 * (limit - 1)));
        assert_eq!(delete.last().unwrap().1, Command::Delete(2 * (limit - 1)));
        rows.push(("remote".into(), Command::Switch(998)));
        let [switch, delete] = branch_groups(&rows);
        assert_eq!(switch.len(), limit);
        assert_eq!(switch.last().unwrap().1, Command::BrowseSwitch);
        assert_eq!(delete.last().unwrap().1, Command::Delete(2 * (limit - 1)));
        rows.push(("last".into(), Command::Delete(999)));
        let [_, delete] = branch_groups(&rows);
        assert_eq!(delete.len(), limit);
        assert_eq!(delete.last().unwrap().1, Command::BrowseDelete);
    }

    #[test]
    fn only_history_snapshots_offer_context_commands() {
        use crate::git::divergence::Direction::Outgoing;
        use Command::*;
        let commands = |action, icon| {
            entries(&action, icon)
                .into_iter()
                .map(|(cmd, _)| cmd)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            commands(Git::HistoryEntry(4, 1), "commit"),
            [
                Changes,
                Files,
                Expand,
                BranchFrom,
                CreateTag,
                CheckoutDetached,
                Merge,
                Rebase,
                CherryPick,
                CopyId,
                CopySubject
            ]
        );
        assert_eq!(
            commands(Git::HistoryEntry(4, 1), "R"),
            [Open, Diff, CopyPath]
        );
        assert_eq!(
            commands(Git::HistoryFolder(4, "a".into(), false), "folder-open"),
            [Diff, Collapse, CopyPath]
        );
        for action in [
            Git::Divergence(4, Outgoing),
            Git::RangeInlineMore(4, Outgoing, 11),
            Git::RangeInlineNote(4, Outgoing, 11),
            Git::HistoryInlineMore(4, 1, 2),
            Git::HistoryInlineNote(4, 1, 2),
            Git::HistoryMore(4),
            Git::HistoryAll(4),
        ] {
            assert!(entries(&action, "more").is_empty());
        }
    }
}
