//! Sapid controls and native Glory lists for source control and unified patches.
use super::*;
#[path = "artifact_ui.rs"]
mod artifact_ui;
#[path = "divergence_ui.rs"]
mod divergence_ui;
#[path = "history_compare_ui.rs"]
mod history_compare_ui;
#[path = "history_files_ui.rs"]
mod history_files_ui;
#[path = "history_inline_ui.rs"]
mod history_inline_ui;
#[path = "history_menu_ui.rs"]
mod history_menu_ui;
#[path = "history_virtual_ui.rs"]
mod history_virtual_ui;
#[path = "overview_ui.rs"]
mod overview_ui;
#[path = "repository_ui.rs"]
mod repository_ui;
#[path = "scm_icons_ui.rs"]
mod scm_icons_ui;
#[path = "scm_tree_ui.rs"]
mod scm_tree_ui;
use crate::git::{Action as Git, Group, Line, history::GraphRow, multi::Section};
use scm_icons_ui::{self as artwork, ScmIcons};

fn change_class(kind: char) -> String {
    if kind == '?' {
        "scm-kind kind-untracked".into()
    } else {
        format!("scm-kind kind-{kind}")
    }
}
fn change_mark(kind: char) -> char {
    match kind {
        '?' => 'U',
        'U' => '!',
        _ => kind,
    }
}

#[derive(Clone, Copy)]
pub struct ScmUi {
    icons: crate::product_icon_ui::Icons,
    file_icons: Cage<crate::file_icon_ui::Style>,
    pub overview: overview_ui::OverviewUi,
    pub artifacts: artifact_ui::ArtifactUi,
    pub tree: scm_tree_ui::TreeUi,
    pub repositories: repository_ui::RepositoryUi,
    pub history: Cage<bool>,
    pub history_title: Cage<String>,
    pub history_notice: Cage<String>,
    pub history_filter: Cage<String>,
    pub history_back: Cage<bool>,
    pub history_tree: Cage<bool>,
    pub history_node: Node,
    pub history_menu: Cage<Option<u64>>,
    pub history_branch_menus: Cage<Vec<Vec<(String, crate::app::HistoryCommand)>>>,
    pub history_position: Cage<f64>,
    pub history_page: Cage<Option<(u64, usize)>>,
    pub comparison: Cage<CompareView>,
    pub history_rows: Cage<Vec<Item>>,
    pub history_graph: Cage<Vec<GraphRow>>,
    range_tracks: Bond<[divergence_ui::Tracks; 2]>,
    pub commit_node: Node,
    pub message: Cage<String>,
    pub summary: Cage<String>,
    pub error: Cage<String>,
    pub tracking: Cage<String>,
    pub sync_busy: Cage<bool>,
    pub detached: Cage<bool>,
    pub operation: Cage<Option<crate::git::integration::Kind>>,
    pub rebase: Cage<Option<crate::git::integration::RebaseProgress>>,
    pub conflicts: Cage<usize>,
    pub stash_preview: Cage<bool>,
    pub can_commit: Cage<bool>,
    pub can_open: Cage<bool>,
    pub counts: [Cage<usize>; 3],
    pub title: Cage<String>,
    pub stats: Cage<String>,
    pub page: Cage<String>,
    pub lines: Cage<Vec<Line>>,
    pub merge_side: Cage<Option<bool>>,
    pub patch_node: Node,
    pub multi: Cage<bool>,
    pub sections: Cage<Vec<Section>>,
    pub section_node: Node,
    pub file_range: Cage<String>,
}

impl ScmUi {
    #[cfg(test)]
    pub fn new(s: &Scope) -> Self {
        Self::with_icons(s, s.cage(Default::default()), s.cage(Default::default()))
    }

    pub fn with_icons(
        s: &Scope,
        icons: crate::product_icon_ui::Icons,
        file_icons: Cage<crate::file_icon_ui::Style>,
    ) -> Self {
        let history_rows = s.cage(Vec::<Item>::new());
        let history_graph = s.cage(Vec::<GraphRow>::new());
        let history_menu = s.cage(None);
        let artwork = ScmIcons {
            product: icons,
            files: file_icons,
        };
        Self {
            icons,
            file_icons,
            overview: overview_ui::OverviewUi::new(s, artwork),
            artifacts: artifact_ui::ArtifactUi::new(s, history_menu, icons),
            repositories: repository_ui::RepositoryUi::new(s, icons),
            tree: scm_tree_ui::TreeUi::new(s, artwork),
            history: s.cage(false),
            history_title: s.cage(String::new()),
            history_notice: s.cage(String::new()),
            history_filter: s.cage("All refs".into()),
            history_back: s.cage(false),
            history_tree: s.cage(false),
            history_node: s.cage(None),
            history_menu,
            history_branch_menus: s.cage(Vec::new()),
            history_position: s.cage(0.),
            history_page: s.cage(None),
            comparison: s.cage(CompareView::default()),
            history_rows,
            history_graph,
            range_tracks: s.bond(move || {
                history_rows
                    .with(|rows| history_graph.with(|graph| divergence_ui::tracks(rows, graph)))
            }),
            commit_node: s.cage(None),
            message: s.cage(String::new()),
            summary: s.cage(String::new()),
            error: s.cage(String::new()),
            tracking: s.cage(String::new()),
            sync_busy: s.cage(false),
            detached: s.cage(false),
            operation: s.cage(None),
            rebase: s.cage(None),
            conflicts: s.cage(0),
            stash_preview: s.cage(false),
            can_commit: s.cage(false),
            can_open: s.cage(false),
            counts: std::array::from_fn(|_| s.cage(0)),
            title: s.cage(String::new()),
            stats: s.cage(String::new()),
            page: s.cage(String::new()),
            lines: s.cage(vec![]),
            merge_side: s.cage(None),
            patch_node: s.cage(None),
            multi: s.cage(false),
            sections: s.cage(vec![]),
            section_node: s.cage(None),
            file_range: s.cage(String::new()),
        }
    }

    fn artwork(self) -> ScmIcons {
        ScmIcons {
            product: self.icons,
            files: self.file_icons,
        }
    }

    fn pane_class(self) -> String {
        if self.overview.open.get() {
            "scm-pane overview-mode"
        } else if self.artifacts.open.get() {
            "scm-pane refs-mode"
        } else if self.history.get() {
            "scm-pane history-mode"
        } else if self.operation.get().is_some() {
            "scm-pane integrating"
        } else {
            "scm-pane"
        }
        .to_owned()
    }

    fn header(self, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
        let button = |label: &'static str, name: &'static str, action: Action| {
            let send = send.clone();
            let command = match &action {
                Action::Cmd(cmd) if cmd == "gitRefs" => "gitRefs",
                Action::Cmd(cmd) if cmd == "gitHistory" => "gitHistory",
                _ => "",
            };
            sapid::button()
                .unstyled()
                .name(name)
                .fill(artwork::control(self.icons, command, label))
                .on_press(move || send(action.clone()))
        };
        view().class("sidehead").fill((
            text()
                .class("heading")
                .content(self.artifacts.open.map(|open| {
                    if *open {
                        "Branches & Tags"
                    } else {
                        "Source Control"
                    }
                    .to_owned()
                })),
            button("Refs", "Branches and Tags", Action::Cmd("gitRefs".into())).class("refs-toggle"),
            button(
                "Changes",
                "Back to Changes",
                Action::Cmd("gitRefsClose".into()),
            )
            .class("refs-return"),
            button("History", "History", Action::Cmd("gitHistory".into())).class("history-toggle"),
            button("Changes", "Show Git Changes", Action::Scm(Git::Changes))
                .class("history-return"),
            sapid::button()
                .unstyled()
                .class("tool i-refresh")
                .name("Refresh Source Control")
                .fill(product::symbol(self.icons, "refresh", glyph("refresh")))
                .on_press(move || {
                    let command =
                        if !self.artifacts.open.get_untracked() && self.history.get_untracked() {
                            "gitHistory"
                        } else {
                            "gitRefresh"
                        };
                    send(Action::Cmd(command.into()))
                }),
        ))
    }

    pub fn sidebar(self, bus: &Bus) -> impl Widget {
        view()
            .class_fn(move || self.pane_class())
            .fill((self.overview.widget(bus), self.single_repository(bus)))
    }

    fn integration_controls(self, bus: &Bus) -> impl Widget {
        use crate::git::integration::Kind;
        view().class("integration-controls").fill((
            text().class("integration-label").content_fn(move || {
                let name = match self.operation.get() {
                    Some(Kind::Merge) => "Merge",
                    Some(Kind::CherryPick) => "Cherry-pick",
                    Some(Kind::Rebase) => "Rebase",
                    None => return String::new(),
                };
                let name = self.rebase.with(|p| {
                    p.as_ref().map_or_else(
                        || name.to_owned(),
                        |p| {
                            format!(
                                "{name} {}/{} · {}",
                                p.step,
                                p.total,
                                p.current.chars().take(8).collect::<String>()
                            )
                        },
                    )
                });
                match self.conflicts.get() {
                    0 => format!("{name} · In progress"),
                    1 => format!("{name} · 1 conflict"),
                    n => format!("{name} · {n} conflicts"),
                }
            }),
            text()
                .class_fn(move || {
                    if self.operation.get() == Some(Kind::Rebase) && self.conflicts.get() > 0 {
                        "rebase-hint"
                    } else {
                        "hidden"
                    }
                    .to_owned()
                })
                .content("Current = new base · Incoming = replay"),
            view().class("scm-buttons").fill((
                operation(self.icons, bus, "Resolve", "gitResolveConflict")
                    .name("Open Next Conflict")
                    .class(self.conflicts.map(|n| {
                        if *n > 0 {
                            "scm-operation resolve"
                        } else {
                            "hidden"
                        }
                        .to_owned()
                    })),
                operation(self.icons, bus, "Continue", "gitContinueOperation")
                    .name("Continue Git Operation")
                    .enabled(self.conflicts.map(|n| *n == 0)),
                operation(self.icons, bus, "Skip…", "gitRebaseSkip")
                    .name("Skip Current Rebase Commit")
                    .class(self.operation.map(|kind| {
                        if *kind == Some(Kind::Rebase) {
                            "scm-operation skip-rebase"
                        } else {
                            "hidden"
                        }
                        .to_owned()
                    })),
                operation(self.icons, bus, "Abort…", "gitAbortOperation")
                    .name("Abort Git Operation")
                    .class("scm-operation abort"),
            )),
        ))
    }

    fn sync_controls(self, bus: &Bus) -> impl Widget {
        let button = |label, name, cmd, class: &'static str| {
            operation(self.icons, bus, label, cmd)
                .name(name)
                .class(class)
                .enabled(self.sync_busy.map(|busy| !*busy))
        };
        view()
            .class_fn(move || {
                if self.detached.get()
                    || self.operation.get().is_some()
                    || self.tracking.with(String::is_empty)
                {
                    "hidden"
                } else {
                    "scm-buttons scm-sync integration-idle"
                }
                .to_owned()
            })
            .fill((
                button(
                    "Pull Rebase",
                    "Pull with Rebase",
                    "gitPullRebase",
                    "scm-operation sync-pull",
                ),
                button(
                    "Sync",
                    "Sync (Pull and Push)",
                    "gitSync",
                    "scm-operation sync-push",
                ),
                button(
                    "Sync Rebase",
                    "Sync with Rebase (Pull and Push)",
                    "gitSyncRebase",
                    "scm-operation sync-rebase",
                ),
            ))
    }

    fn single_repository(self, bus: &Bus) -> impl Widget {
        let commit_label = self.counts[0].map(|n| {
            if *n == 0 {
                "Commit Staged".to_owned()
            } else {
                format!("Commit Staged ({n})")
            }
        });
        let commit_bus = bus.clone();
        let header = bus.clone();
        let launch = bus.clone();
        view().class("scm-working").fill((
            self.header(move |action| header.send(action)),
            self.repositories.widget(bus),
            self.artifacts.widget(bus),
            overview_ui::summary(self.summary, move |action| launch.send(action)),
            self.history_list(bus),
            view().class("scm-actions").fill((
                text()
                    .class(self.tracking.map(|s| {
                        if s.is_empty() {
                            "hidden".to_owned()
                        } else {
                            "scm-tracking".to_owned()
                        }
                    }))
                    .content(self.tracking),
                view().class("scm-buttons integration-idle").fill((
                    operation(self.icons, bus, "Branches", "gitBranches")
                        .class("scm-operation scm-branches"),
                    operation(self.icons, bus, "New", "gitCreate"),
                    operation(self.icons, bus, "Delete", "gitDelete"),
                    operation(self.icons, bus, "Detach…", "gitCheckoutDetached")
                        .name("Checkout Detached"),
                )),
                view().class("scm-buttons integration-idle").fill((
                    operation(self.icons, bus, "Fetch", "gitFetch"),
                    operation(self.icons, bus, "Pull", "gitPull").class(
                        self.detached
                            .map(|yes| if *yes { "hidden" } else { "scm-operation" }.to_owned()),
                    ),
                    operation(self.icons, bus, "Push", "gitPush").class(
                        self.detached
                            .map(|yes| if *yes { "hidden" } else { "scm-operation" }.to_owned()),
                    ),
                    operation(self.icons, bus, "Return", "gitReturnBranch")
                        .name("Return to Previous Branch")
                        .class(self.detached.map(|yes| {
                            if *yes {
                                "scm-operation scm-return"
                            } else {
                                "hidden"
                            }
                            .to_owned()
                        })),
                    operation(self.icons, bus, "Remotes", "gitRemotes")
                        .class("scm-operation scm-remotes"),
                )),
                self.sync_controls(bus),
                view().class("scm-buttons integration-idle").fill((
                    operation(self.icons, bus, "Merge…", "gitMerge")
                        .name("Merge into Current Branch"),
                    operation(self.icons, bus, "Rebase…", "gitRebase")
                        .name("Rebase Current Branch onto")
                        .class(
                            self.detached
                                .map(|d| if *d { "hidden" } else { "scm-operation" }.to_owned()),
                        ),
                    operation(self.icons, bus, "Cherry-pick…", "gitCherryPick")
                        .name("Cherry-pick Commit")
                        .class("scm-operation pick-commit"),
                )),
                self.integration_controls(bus),
                text()
                    .class(self.error.map(|s| {
                        if s.is_empty() {
                            "hidden".to_owned()
                        } else {
                            "scm-error".to_owned()
                        }
                    }))
                    .content(self.error),
            )),
            field(
                self.commit_node,
                self.message,
                "Commit message  ·  Ctrl+Enter",
                bus,
                Focus::Commit,
            ),
            view().class("scm-submit").fill((
                sapid::button()
                    .unstyled()
                    .class(self.can_commit.map(|on| {
                        if *on {
                            "scm-commit ready".to_owned()
                        } else {
                            "scm-commit".to_owned()
                        }
                    }))
                    .enabled(self.can_commit)
                    .name(commit_label)
                    .fill((
                        product::symbol(self.icons, "git-commit", ""),
                        text().selectable(false).content(commit_label),
                    ))
                    .on_press(move || commit_bus.send(Action::Cmd("gitCommit".into()))),
                operation(self.icons, bus, "Stash…", "gitStashMenu")
                    .name("Stash Actions")
                    .class("scm-operation scm-stash"),
            )),
            self.tree.widget(bus),
        ))
    }

    fn history_list(self, bus: &Bus) -> impl Widget {
        let select = bus.clone();
        let tools = bus.clone();
        let compare = bus.clone();
        let header = bus.clone();
        view().class("history-view").fill((
            self.history_header(move |action| header.send(action)),
            text()
                .class(self.error.map(|s| {
                    if s.is_empty() {
                        "hidden".to_owned()
                    } else {
                        "scm-error".to_owned()
                    }
                }))
                .content(self.error),
            divergence_ui::notice(self.history_notice),
            self.history_comparison(move |action| compare.send(action)),
            self.history_tools(move |action| tools.send(action)),
            self.history_items(move |action| select.send(action)),
        ))
    }

    fn history_row(
        self,
        mut item: Item,
        send: impl Fn(Action) + Clone + 'static,
    ) -> glory::ui::View {
        if let Action::Scm(Git::HistoryFolder(id, path, _)) = &item.action {
            return history_files_ui::folder(self.artwork(), *id, path, &item, send);
        }
        if let Some(child) = self.history_child(&item, &send) {
            return child;
        }
        let kind = item.icon.strip_suffix("-open").unwrap_or(&item.icon);
        let is_commit = matches!(kind, "commit" | "merge");
        let file = !is_commit && matches!(&item.action, Action::Scm(Git::HistoryEntry(..)));
        let mut class = String::from("history-row");
        if file {
            class.push_str(" history-file");
        }
        if is_commit {
            class.push_str(" history-commit");
        }
        if item.active {
            class.push_str(" history-head");
        }
        let mut row = view().class(class);
        if file {
            if item.depth > 0 {
                // Reserve space for the glyph in the same visual indentation
                // budget as the folder above, even next to "Open prior".
                row = row.fill(history_files_ui::indent(item.depth.min(4)));
            }
            row = row.fill(
                self.artwork()
                    .snapshot(&item.detail, kind.chars().next().unwrap_or(' ')),
            );
            item.label = item.label.replace(char::is_control, "�");
            item.detail = item.detail.replace(char::is_control, "�");
        }
        // Direction rows are comparisons, not commits. The graph
        // remains indexed by HistoryEntry, never by visible row.
        let expanded = item.icon.ends_with("-open");
        let label = if let Action::Scm(Git::Divergence(id, direction)) = &item.action {
            row = row.fill((
                self.direction_lane(*direction, true),
                history_inline_ui::expand(
                    self.icons,
                    expanded,
                    direction.label().to_owned(),
                    Git::RangeExpand(*id, *direction, !expanded),
                    send.clone(),
                ),
            ));
            item.label.clone()
        } else if is_commit {
            if let Action::Scm(Git::HistoryEntry(id, index)) = &item.action {
                if let Some(graph) = self.history_graph.with_untracked(|rows| {
                    rows.get(*index)
                        .map(|g| lanes(g, Some((kind == "merge", item.active))))
                }) {
                    row = row.fill(graph);
                }
                row = row.fill(history_inline_ui::expand(
                    self.icons,
                    expanded,
                    format!(
                        "commit {} · {}",
                        index + 1,
                        item.label.replace(char::is_control, " ")
                    ),
                    Git::HistoryExpand(*id, *index, !expanded),
                    send.clone(),
                ));
            }
            item.label.clone()
        } else if item.icon == "all" {
            item.label.clone()
        } else {
            let prefix = if item.icon == "more" {
                "…"
            } else {
                item.icon.as_str()
            };
            format!("{prefix}  {}", item.label)
        };
        let primary = send.clone();
        let action = item.action.clone();
        row = row.fill(
            sapid::button()
                .unstyled()
                .class("history-entry")
                .name(format!("{} · {}", item.label, item.detail))
                .fill((
                    text()
                        .class(format!("history-subject kind-{kind}"))
                        .content(label),
                    text().class("history-info").content(item.detail.clone()),
                ))
                .on_press(move || primary(action.clone())),
        );
        if let Action::Scm(Git::HistoryEntry(id, index)) = item.action {
            if file {
                row = row.fill(history_files_ui::open(
                    self.icons,
                    id,
                    index,
                    item.icon == "D",
                    item.detail,
                    send,
                ));
            } else {
                row = row.fill(self.history_pick(id, index, item.label, send));
            }
        }
        row
    }

    pub fn diff(self, bus: &Bus, icons: ProductIcons) -> impl Widget {
        let tool = toolbar(icons);
        let action = diff_button(self.icons);
        let select = bus.clone();
        let sections = bus.clone();
        view()
            .class(self.multi.map(|multi| {
                if *multi {
                    "scm-diff multi-diff".to_owned()
                } else {
                    "scm-diff".to_owned()
                }
            }))
            .fill((
                view().class("diff-top").fill((
                    operation(self.icons, bus, "‹ Merge", "mergeReturn")
                        .name("Return to Merge Editor (Esc)")
                        .class(self.merge_side.map(|side| {
                            if side.is_some() {
                                "diff-open"
                            } else {
                                "hidden"
                            }
                            .to_owned()
                        })),
                    text().class("diff-name").content(self.title),
                    view()
                        .class(self.stash_preview.map(|visible| {
                            if *visible { "stash-tools" } else { "hidden" }.to_owned()
                        }))
                        .fill((
                            operation(self.icons, bus, "Apply", "gitStashApplyEditor")
                                .name("Apply Previewed Stash")
                                .class("diff-open"),
                            operation(self.icons, bus, "Pop", "gitStashPopEditor")
                                .name("Pop Previewed Stash")
                                .class("diff-open"),
                            operation(self.icons, bus, "Drop…", "gitStashDropEditor")
                                .name("Drop Previewed Stash")
                                .class("diff-open stash-drop"),
                        )),
                    operation(self.icons, bus, "Other Side", "mergeOtherSide")
                        .name("Compare the other side with Base")
                        .label(self.merge_side.map(|side| {
                            if *side == Some(true) {
                                "View Current"
                            } else {
                                "View Incoming"
                            }
                            .to_owned()
                        }))
                        .class(self.merge_side.map(|side| {
                            if side.is_some() {
                                "diff-open"
                            } else {
                                "hidden"
                            }
                            .to_owned()
                        })),
                    text().class("diff-stats").content(self.stats),
                    view()
                        .class(self.page.map(|p| {
                            if p.is_empty() {
                                "hidden".to_owned()
                            } else {
                                "diff-pager".to_owned()
                            }
                        }))
                        .fill((
                            action(bus, "‹", "Previous Page", Git::Page(-1)).class("scm-stage"),
                            text().content(self.page),
                            action(bus, "›", "Next Page", Git::Page(1)).class("scm-stage"),
                        )),
                    action(bus, "Open File", "Open File", Git::OpenDiff).class(self.can_open.map(
                        |open| {
                            if *open {
                                "diff-open".to_owned()
                            } else {
                                "hidden".to_owned()
                            }
                        },
                    )),
                    tool(bus, "close", "Close Diff (Esc)", "closeDiff"),
                )),
                view().class("multi-tools").fill((
                    operation(self.icons, bus, "‹ Previous", "gitDiffPrev"),
                    operation(self.icons, bus, "Next ›", "gitDiffNext"),
                    action(bus, "Collapse All", "Collapse All Files", Git::Collapse)
                        .class("multi-collapse"),
                    view().class("spacer"),
                    view()
                        .class(self.file_range.map(|range| {
                            if range.is_empty() {
                                "hidden".to_owned()
                            } else {
                                "diff-pager".to_owned()
                            }
                        }))
                        .fill((
                            action(bus, "‹", "Previous Files", Git::FileWindow(-1))
                                .class("scm-stage"),
                            text().content(self.file_range),
                            action(bus, "›", "Next Files", Git::FileWindow(1)).class("scm-stage"),
                        )),
                )),
                view()
                    .class("multi-scroll")
                    .node_ref(self.section_node)
                    .fill(
                        each(self.sections)
                            .key(|s| {
                                (
                                    s.view,
                                    s.index,
                                    s.active,
                                    s.expanded,
                                    s.page,
                                    s.stats.clone(),
                                )
                            })
                            .seed(move |s| section(self.artwork(), &sections, s)),
                    ),
                view().class("diff-scroll").node_ref(self.patch_node).fill(
                    each(self.lines)
                        .key(Clone::clone)
                        .seed(move |line| diff_line(self.icons, &select, line)),
                ),
            ))
    }
}

fn diff_line(icons: ProductIcons, bus: &Bus, line: Line) -> impl Widget + use<> {
    let mut row = view();
    if let Some((id, group)) = line.hunk {
        let label = if group == Group::Staged {
            "Unstage Hunk"
        } else {
            "Stage Hunk"
        };
        row = row.class("diff-actions").fill(
            diff_button(icons)(bus, label, label, Git::Hunk(id, line.number)).class("diff-apply"),
        );
    }
    row.fill(
        text()
            .class(format!("diff-line diff-{}", line.style))
            .content(line.text),
    )
}

fn section(art: ScmIcons, bus: &Bus, s: Section) -> impl Widget + use<> {
    let action = diff_button(art.product);
    let toggle = bus.clone();
    let (id, index) = (s.view, s.index);
    let mut header = view()
        .class(if s.active {
            "multi-head active"
        } else {
            "multi-head"
        })
        .fill(
            sapid::button()
                .unstyled()
                .class("multi-toggle")
                .name(format!("Toggle diff for {}", s.path))
                .fill((
                    artwork::disclosure(art.product, s.expanded),
                    art.snapshot(&s.path, s.kind),
                    text()
                        .class(change_class(s.kind))
                        .content(s.kind.to_string()),
                    text().class("diff-name").content(s.path),
                    text().class("diff-stats").content(s.stats),
                ))
                .on_press(move || toggle.send(Action::Scm(Git::Section(id, index)))),
        );
    if s.pages > 1 {
        header = header.fill(
            view().class("diff-pager").fill((
                action(
                    bus,
                    "‹",
                    "Previous Hunk Page",
                    Git::SectionPage(id, index, -1),
                )
                .class("scm-stage"),
                text().content(format!("{} / {}", s.page + 1, s.pages)),
                action(bus, "›", "Next Hunk Page", Git::SectionPage(id, index, 1))
                    .class("scm-stage"),
            )),
        );
    }
    let mut panel = view().class("multi-file").fill(header);
    for line in s.lines {
        panel = panel.fill(diff_line(art.product, bus, line));
    }
    panel
}

// The graph is a sibling of the Sapid row button. Each lane spans two
// half-rows, meeting its neighbours exactly at the 48px row boundary.
const VISIBLE_LANES: usize = 6;

fn lanes(row: &GraphRow, marker: Option<(bool, bool)>) -> impl Widget + use<> {
    const MAX: usize = VISIBLE_LANES;
    let last = row
        .incoming
        .iter()
        .chain(&row.outgoing)
        .copied()
        .max()
        .unwrap_or(0)
        .max(row.node);
    let x = |lane: usize| 7. + 12. * lane.min(MAX) as f64;
    let segment = |lane: usize, left: f64, top: f64, width: f64, height: f64| {
        view()
            .class(format!("history-lane lane-{}", lane % MAX))
            .style(
                Style::new()
                    .position(Position::Absolute)
                    .left(Length::Px(left))
                    .top(Length::Px(top))
                    .width(Length::Px(width))
                    .height(Length::Px(height)),
            )
    };
    let mut graph = view()
        .class("history-graph")
        .style(Style::new().width(Length::Px(x(last) + 8.)));
    // Children below a commit carry its outgoing lanes straight through
    // without duplicating the commit marker or its parent connections.
    if marker.is_none() {
        for &lane in row.outgoing.iter().take_while(|&&i| i < MAX) {
            graph = graph.fill(segment(lane, x(lane), 0., 2., 48.));
        }
    } else {
        for (top, lanes) in [(0., &row.incoming), (24., &row.outgoing)] {
            for &lane in lanes.iter().take_while(|&&i| i < MAX) {
                graph = graph.fill(segment(lane, x(lane), top, 2., 24.));
            }
        }
        for &parent in &row.parents {
            if parent != row.node && parent.min(row.node) < MAX {
                let left = x(parent.min(row.node));
                graph = graph.fill(segment(
                    parent.max(row.node),
                    left,
                    23.,
                    x(parent.max(row.node)) - left + 2.,
                    2.,
                ));
            }
        }
    }
    if let Some((merge, head)) = marker
        && row.node < MAX
    {
        let kind = if head {
            "head"
        } else if merge {
            "merge"
        } else {
            "commit"
        };
        graph = graph.fill(
            view()
                .class(format!("history-dot dot-{kind} lane-{}", row.node))
                .style(
                    Style::new()
                        .position(Position::Absolute)
                        .left(Length::Px(x(row.node) - 4.))
                        .top(Length::Px(19.)),
                ),
        );
    }
    if last >= MAX {
        graph = graph.fill(text().class("history-overflow").content("…"));
    }
    graph
}

fn operation(
    icons: ProductIcons,
    bus: &Bus,
    label: &'static str,
    cmd: &'static str,
) -> sapid::Button {
    let bus = bus.clone();
    let button = sapid::button()
        .unstyled()
        .class("scm-operation")
        .name(label)
        .on_press(move || bus.send(Action::Cmd(cmd.to_owned())));
    if cmd == "mergeOtherSide" {
        button // A dynamic label is set by the caller.
    } else {
        button.fill(artwork::control(icons, cmd, label))
    }
}

fn diff_button(
    icons: ProductIcons,
) -> impl Fn(&Bus, &'static str, &'static str, Git) -> sapid::Button {
    move |bus, label, name, action| {
        let id = match &action {
            Git::Page(by) | Git::FileWindow(by) | Git::SectionPage(_, _, by) => {
                if *by < 0 {
                    "chevron-left"
                } else {
                    "chevron-right"
                }
            }
            Git::OpenDiff => "go-to-file",
            Git::Collapse => "collapse-all",
            _ => "", // Preserve both hunk labels; they act directly on the index.
        };
        let bus = bus.clone();
        sapid::button()
            .unstyled()
            .name(name)
            .fill(product::symbol(icons, id, label))
            .on_press(move || bus.send(Action::Scm(action.clone())))
    }
}
