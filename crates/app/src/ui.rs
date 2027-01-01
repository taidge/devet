//! The workbench is a stable Glory tree. Only changed rows and fields are patched.
#[path = "activity_ui.rs"]
mod activity_ui;
#[path = "console_ui.rs"]
mod console_ui;
pub(crate) use activity_ui::{Activity, TestBadge};
#[path = "debug_ui.rs"]
mod debug_ui;
#[path = "embedded_popup.rs"]
mod embedded_popup;
#[cfg(test)]
#[path = "file_icon_ui_tests.rs"]
mod file_icon_tests;
#[path = "gutter_ui.rs"]
mod gutter_ui;
#[path = "hierarchy_ui.rs"]
mod hierarchy_ui;
pub(crate) use embedded_popup::EmbeddedPopup;
#[path = "inlay_ui.rs"]
mod inlay_ui;
#[path = "process_ui.rs"]
mod process_ui;
#[cfg(test)]
#[path = "product_icon_ui_tests.rs"]
mod product_icon_tests;
pub use hierarchy_ui::HierarchyRow;
pub use inlay_ui::{HintDetail, HintRow};
#[path = "coverage_ui.rs"]
mod coverage_ui;
pub(crate) use coverage_ui::{CoveragePanel, CoverageRow};
#[path = "jobs_ui.rs"]
mod jobs_ui;
#[path = "marker_ui.rs"]
pub(crate) mod marker_ui;
#[path = "outline_ui.rs"]
mod outline_ui;
#[path = "peek_zone_ui.rs"]
pub(crate) mod peek_zone_ui;
#[path = "reference_ui.rs"]
pub(crate) mod reference_ui;
#[path = "test_peek_ui.rs"]
pub(crate) mod test_peek_ui;
#[path = "test_results_ui.rs"]
mod test_results_ui;
#[path = "timeline_ui.rs"]
mod timeline_ui;
pub use outline_ui::{OutlineRow, OutlineUi};
#[path = "merge_snapshot_ui.rs"]
mod merge_snapshot_ui;
#[path = "merge_ui.rs"]
mod merge_ui;
#[path = "scm_ui.rs"]
mod scm_ui;
#[path = "search_editor_ui.rs"]
mod search_editor_ui;
#[path = "search_ui.rs"]
mod search_ui;
#[path = "terminal_find_ui.rs"]
mod terminal_find_ui;
#[path = "terminal_menu_ui.rs"]
mod terminal_menu_ui;
pub(crate) use terminal_menu_ui::terminal_fix_rows;
pub use terminal_menu_ui::{DecorationMenu, TerminalMenu};
#[path = "terminal_notice_ui.rs"]
mod terminal_notice_ui;
pub(crate) use terminal_notice_ui::{Notice, NoticeOp, NoticeUi};
#[path = "terminal_suggest_ui.rs"]
mod terminal_suggest_ui;
pub(crate) use terminal_suggest_ui::TermSuggest;
#[path = "tools_ui.rs"]
mod tools_ui;
use crate::app::{Action, Bus, FileAction, Focus};
use crate::file_icon_ui;
use crate::product_icon_ui::{self as product, Icons as ProductIcons};
use crate::viewport::Viewport;
use glory::prelude::*;
use glory::render::NodeId;
pub use jobs_ui::TestRow;
pub use merge_ui::MERGE_PAGE;
use std::path::PathBuf;
pub(crate) use tools_ui::{HintHit, InitialHint};
pub use tools_ui::{TerminalSelection, Tools};
type Node = Cage<Option<NodeId>>;

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct ReviewTab {
    pub id: u64,
    pub file: usize,
    pub label: String,
    pub active: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Tab {
    pub id: u64,
    pub title: String,
    pub path: Option<PathBuf>,
    pub language: String,
    pub active: bool,
    pub dirty: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Item {
    pub label: String,
    pub detail: String,
    pub icon: String,
    pub action: Action,
    pub depth: usize,
    pub active: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CompareView {
    pub view_id: u64,
    pub base: String,
    pub subject: String,
    pub index: Option<usize>,
    pub target: String,
    pub target_subject: String,
}

#[derive(Clone, Copy)]
pub struct Ui {
    pub(crate) term_suggest: Cage<Option<TermSuggest>>,
    pub(crate) notices: NoticeUi,
    pub outline: outline_ui::OutlineUi,
    pub peek: hierarchy_ui::PeekUi,
    pub hint_view: inlay_ui::HintUi,
    pub merge: merge_ui::MergeUi,
    pub snapshot: merge_snapshot_ui::SnapshotUi,
    pub batch: search_ui::BatchUi,
    pub search_editor: search_editor_ui::SearchEditorUi,
    pub find_options: Cage<crate::workspace::Options>,
    pub search_options: Cage<crate::workspace::Options>,
    pub match_count: Cage<String>,
    pub find_in_selection: Cage<bool>,
    pub activity: Activity,
    pub debug: debug_ui::DebugUi,
    pub gutter: Cage<Option<crate::app::GutterMenu>>,
    pub references: [reference_ui::ReferenceUi; 2],
    pub marker: [marker_ui::MarkerUi; 2],
    pub test_peek: [test_peek_ui::TestPeekUi; 2],
    pub(crate) processes: process_ui::ProcessUi,
    pub scm: scm_ui::ScmUi,
    pub root: Cage<String>,
    pub(crate) tree_root: Cage<PathBuf>,
    pub(crate) file_icons: Cage<file_icon_ui::Style>,
    pub(crate) product_icons: Cage<crate::product_icon_ui::Style>,
    pub layout: Cage<String>,
    pub tree: Cage<Vec<Item>>,
    pub timeline: timeline_ui::Timeline,
    pub tree_node: Node,
    pub tree_focus: Cage<Option<PathBuf>>,
    tree_press: Cage<(bool, bool)>,
    pub(crate) tree_bounds: Cage<Option<glory::render::Rect>>,
    pub(crate) tree_offset: Cage<f64>,
    pub(crate) tree_version: Cage<u64>,
    // None within the tuple means the root, including the space below the last row.
    pub(crate) tree_drop: Cage<Option<(Option<PathBuf>, bool, usize)>>,
    pub(crate) tree_suppress: Cage<bool>,
    pub hits: Cage<Vec<Item>>,
    pub query: Cage<String>,
    pub summary: Cage<String>,
    pub palette: Cage<String>,
    pub recent_fuzzy: Cage<bool>,
    pub recent_token: Cage<u64>,
    pub recent_file: Cage<String>,
    pub recent_path: Cage<String>,
    pub review: Cage<String>,
    pub review_tabs: Cage<Vec<ReviewTab>>,
    pub review_hunks: Cage<Option<(u64, usize, usize)>>,
    pub review_tree: Cage<std::collections::BTreeMap<usize, (Option<bool>, bool)>>,
    pub review_node: Node,
    pub choices_node: Node,
    pub filter: Cage<String>,
    pub choices: Cage<Vec<Item>>,
    pub tabs: Cage<Vec<Tab>>,
    active_tab: Node,
    active_side_tab: Node,
    active_review_tab: Node,
    pub crumbs: [Cage<Vec<Item>>; 2],
    pub cursor: Cage<String>,
    pub format: Cage<String>,
    pub language: Cage<String>,
    pub status: Cage<String>,
    pub(crate) signature_alert: Cage<Option<String>>,
    pub(crate) terminal_announcements: Cage<Vec<(u64, std::time::Instant)>>,
    pub branch: Cage<String>,
    pub viewport: Viewport,
    pub peer: Viewport,
    pub peer_code: Node,
    pub peer_input: Node,
    pub tools: Tools,
    pub code: Node,
    pub input: Node,
    pub search_node: Node,
    pub picker_node: Node,
    pub find_node: Node,
    pub replace_node: Node,
    pub find_mode: Cage<String>,
    pub needle: Cage<String>,
    pub replacement: Cage<String>,
}

impl Ui {
    pub fn new(s: &Scope) -> Self {
        // Both kinds of tab share the same horizontal scroller. Follow mounted
        // nodes, not a numeric index that can shift as files open and close.
        let active_tab: Node = s.cage(None);
        let active_side_tab: Node = s.cage(None);
        let active_review_tab: Node = s.cage(None);
        let tree_node: Node = s.cage(None);
        let tree_bounds = s.cage(None);
        let tree_offset = s.cage(0.);
        let tree = s.cage(Vec::<Item>::new());
        let tree_version = s.cage(0_u64);
        let tree_drop = s.cage(None);
        for current in [active_tab, active_side_tab, active_review_tab] {
            let scope = s.downgrade();
            s.owner().effect(move || {
                if let Some(tab) = current.get()
                    && let Some(scope) = scope.upgrade()
                {
                    let _ = scope.action(glory::render::Action::ScrollIntoView(tab));
                }
            });
        }
        let tools = Tools::new(s);
        let new_viewport = || {
            let viewport = Viewport::new(s);
            viewport.test_icons(tools.product_icons);
            viewport
        };
        let tabs = s.cage(vec![]);
        let file_icons = s.cage(Default::default());
        Self {
            active_tab,
            active_side_tab,
            active_review_tab,
            term_suggest: s.cage(None),
            notices: NoticeUi::new(s),
            timeline: timeline_ui::Timeline::new(s),
            outline: outline_ui::OutlineUi::new(s),
            merge: merge_ui::MergeUi::new(s),
            snapshot: merge_snapshot_ui::SnapshotUi::new(s),
            peek: hierarchy_ui::PeekUi::new(s),
            hint_view: inlay_ui::HintUi::new(s),
            batch: search_ui::BatchUi::new(s),
            search_editor: search_editor_ui::SearchEditorUi::new(s),
            find_options: s.cage(crate::workspace::Options {
                case: true,
                ..Default::default()
            }),
            search_options: s.cage(Default::default()),
            match_count: s.cage(String::new()),
            find_in_selection: s.cage(false),
            activity: Activity::new(s, tabs),
            debug: debug_ui::DebugUi::with_icons(s, tools.product_icons),
            gutter: s.cage(None),
            references: std::array::from_fn(|_| reference_ui::ReferenceUi::new(s)),
            marker: std::array::from_fn(|_| marker_ui::MarkerUi::new(s)),
            test_peek: std::array::from_fn(|_| test_peek_ui::TestPeekUi::new(s)),
            processes: process_ui::ProcessUi::new(s),
            scm: scm_ui::ScmUi::with_icons(s, tools.product_icons, file_icons),
            root: s.cage(String::new()),
            tree_root: s.cage(PathBuf::new()),
            file_icons,
            product_icons: tools.product_icons,
            layout: s.cage("workbench explorer".into()),
            tree,
            tree_node,
            tree_bounds,
            tree_offset,
            tree_version,
            tree_drop,
            tree_suppress: s.cage(false),
            tree_focus: s.cage(None),
            tree_press: s.cage((false, false)),
            hits: s.cage(vec![]),
            query: s.cage(String::new()),
            summary: s.cage("Search workspace files".into()),
            palette: s.cage(String::new()),
            recent_fuzzy: s.cage(false),
            recent_token: s.cage(0),
            recent_file: s.cage(String::new()),
            recent_path: s.cage(String::new()),
            review: s.cage(String::new()),
            review_tabs: s.cage(Vec::new()),
            review_hunks: s.cage(None),
            review_tree: s.cage(Default::default()),
            review_node: s.cage(None),
            choices_node: s.cage(None),
            filter: s.cage(String::new()),
            choices: s.cage(vec![]),
            tabs,
            crumbs: [s.cage(vec![]), s.cage(vec![])],
            cursor: s.cage(String::new()),
            format: s.cage(String::new()),
            language: s.cage(String::new()),
            status: s.cage("Ready".into()),
            signature_alert: s.cage(None),
            terminal_announcements: s.cage(Vec::new()),
            branch: s.cage(String::new()),
            viewport: new_viewport(),
            peer: new_viewport(),
            peer_code: s.cage(None),
            peer_input: s.cage(None),
            tools,
            code: s.cage(None),
            input: s.cage(None),
            search_node: s.cage(None),
            picker_node: s.cage(None),
            find_node: s.cage(None),
            replace_node: s.cage(None),
            find_mode: s.cage(String::new()),
            needle: s.cage(String::new()),
            replacement: s.cage(String::new()),
        }
    }
}

pub fn set<T: PartialEq + 'static>(field: Cage<T>, value: T) {
    if field.with_untracked(|old| *old != value) {
        field.revise(|v| *v = value);
    }
}

pub fn icon(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "rs" => "rust",
        "toml" | "ini" | "yaml" | "yml" => "config",
        "js" | "jsx" | "mjs" => "js",
        "ts" | "tsx" => "ts",
        "py" => "python",
        "md" | "mdx" => "markdown",
        "css" | "scss" => "css",
        "html" | "htm" => "html",
        "lock" => "lock",
        "gitignore" | "gitattributes" => "git",
        "json" => "json",
        "svg" | "png" | "jpg" => "photo",
        _ => "file",
    }
}

pub(crate) fn glyph(class: &str) -> &'static str {
    match class {
        "debug" => "▶",
        "testing" => "\u{e9d9}",
        "extensions" => "\u{e74c}",
        "task" => "\u{e9d5}",
        "stop" => "\u{e71a}",
        "split" | "term-side" => "◫",
        "compare" => "\u{e8ab}",
        "join" => "□",
        "rename" | "workspace-edit" | "workspace-edit-disabled" => "\u{e8ac}",
        "references" => "\u{e71b}",
        "terminal" => "",
        "problems" => "",
        "error" => "",
        "warning" => "",
        "info" => "",
        "back" => "",
        "definition" => "",
        "symbol" => "",
        "trash" => "",
        "clear" => "",
        "new" => "",
        "folder-new" => "\u{e8f4}",
        "file-actions" => "\u{e712}",
        "open" => "",
        "folder" => "",
        "expanded" => "",
        "refresh" => "",
        "collapse" => "",
        "sidebar" => "",
        "save" => "",
        "command" | "review-disabled" => "",
        "term-history" => "\u{e81c}",
        "term-fix" => "\u{ea80}",
        "term-port" => "\u{e8ce}",
        "term-to-editor" => "\u{e898}",
        "term-to-panel" => "\u{e896}",
        "term-new-window" => "\u{e78b}",
        "term-to-window" => "\u{e8a7}",
        "term-pin" => "\u{e718}",
        "term-unpin" => "\u{e77a}",
        "term-paste" => "\u{e77f}",
        "term-copy" => "\u{e8c8}",
        "term-select-all" => "\u{e8b3}",
        "files" => "",
        "search" | "find" => "",
        "keyboard" => "",
        "close" => "",
        "prev" => "",
        "next" => "",
        "replace" => "",
        "config" => "",
        "lock" => "",
        "git" => "Git",
        "ref-on" => "\u{e73d}",
        "ref-mixed" => "\u{e73b}",
        "ref-off" => "\u{e739}",
        "ref-apply" => "\u{e73e}",
        "photo" => "",
        "file" | "term-source" => "",
        "term-multiline" => "\u{e8fd}",
        "rust" => "R",
        "markdown" => "M↓",
        "json" => "{}",
        "html" => "<>",
        "python" => "Py",
        "ts" => "TS",
        "js" => "JS",
        "css" => "#",
        "down" => "",
        "collapsed" => "\u{e76c}",
        _ => "",
    }
}

fn toolbar(
    icons: ProductIcons,
) -> impl Fn(&Bus, &'static str, &str, &'static str) -> sapid::Button + Copy {
    product_buttons(icons, false, |style, _| style.foreground)
}

fn product_buttons(
    icons: ProductIcons,
    activity: bool,
    color: impl Fn(&product::Style, &str) -> [u8; 4] + Copy + 'static,
) -> impl Fn(&Bus, &'static str, &str, &'static str) -> sapid::Button + Copy {
    move |bus: &Bus, class: &'static str, name: &str, cmd: &'static str| {
        let bus = bus.clone();
        let id = product::tool_id(class, cmd, activity);
        let ink = move |style: &product::Style| color(style, cmd);
        let side = if activity { 24. } else { 16. };
        sapid::button()
            .unstyled()
            .class(format!("tool i-{class}"))
            .name(name.to_owned())
            .fill(product::picture(icons, id, side, ink, move || {
                text().selectable(false).content(glyph(class))
            }))
            .on_press(move || bus.send(Action::Cmd(cmd.into())))
    }
}

fn items(rows: Cage<Vec<Item>>, bus: &Bus) -> impl Widget {
    let bus = bus.clone();
    each(rows)
        .key(Clone::clone)
        .seed(move |i| item_button(i, bus.clone(), None))
}

fn tree_path(action: &Action) -> Option<&PathBuf> {
    match action {
        Action::Open(path, _) | Action::Toggle(path) => Some(path),
        _ => None,
    }
}

impl Ui {
    // Sapid delivers one Activate at release. Use the modifiers held at
    // pointer-down even if the user releases Ctrl before the mouse button.
    pub(crate) fn explorer_modifiers(self, toggle: bool, range: bool) {
        set(self.tree_press, (toggle, range));
    }

    pub(crate) fn reveal_explorer(self, scope: &Scope) {
        use glory::render::{Query, QueryValue};
        let Some(node) = self.tree_node.get_untracked() else {
            return;
        };
        let Some(path) = self.tree_focus.get_untracked() else {
            return;
        };
        let scroll_scope = scope.clone();
        let _ = scope.request(Query::ScrollMetrics(node), move |reply| {
            let Ok(QueryValue::ScrollMetrics(m)) = reply else {
                return;
            };
            if self.tree_node.get_untracked() != Some(node)
                || self
                    .tree_focus
                    .with_untracked(|focus| focus.as_ref() != Some(&path))
                || m.viewport_height <= 0.
            {
                return;
            }
            let index = self.tree.with_untracked(|rows| {
                rows.iter()
                    .position(|row| tree_path(&row.action) == Some(&path))
            });
            if let Some(index) = index {
                // Match .tree padding and .tree-entry height in workbench.css.
                let top = 5. + index as f64 * 27.;
                let y = m.y.min(top).max(top + 27. - m.viewport_height);
                if y != m.y {
                    let _ = scroll_scope.action(glory::render::Action::ScrollTo { node, x: 0., y });
                }
            }
        });
    }
}

fn explorer_tree(ui: Ui, bus: &Bus) -> impl Widget {
    use glory::render::{ContextEditPolicy, FocusMode, Role, SemanticId, Semantics};
    use std::sync::atomic::{AtomicU64, Ordering};
    static REGION: AtomicU64 = AtomicU64::new(1);
    let focus = bus.clone();
    let owner = std::cell::Cell::new(None);
    let bus = bus.clone();
    let resize_bus = bus.clone();
    let items = each(ui.tree).key(Clone::clone).seed(move |i| {
        let bus = bus.clone();
        let menu = bus.clone();
        let path = tree_path(&i.action).cloned();
        let marker = path.clone();
        let selected = i.active;
        let name = i.label.clone();
        let (button, action) = item_control(i, Some((ui.file_icons, ui.product_icons)));
        let id = SemanticId::new(format!(
            "explorer-{}",
            REGION.fetch_add(1, Ordering::Relaxed)
        ))
        .unwrap();
        view()
            .role(Role::Group)
            .name(name)
            .class(ui.tree_focus.map(move |focus| {
                let over = ui.tree_drop.with(|target| match target {
                    Some((Some(path), copy, _)) if marker.as_ref() == Some(path) => Some(*copy),
                    _ => None,
                });
                if let Some(copy) = over {
                    if copy {
                        "tree-entry tree-copy"
                    } else {
                        "tree-entry tree-move"
                    }
                } else if focus.is_some() && focus == &marker {
                    "tree-entry tree-focus"
                } else {
                    "tree-entry"
                }
                .to_owned()
            }))
            .semantics(Some(Box::new(Semantics {
                id: Some(id),
                context_menu: Some(ContextEditPolicy::Native),
                ..Default::default()
            })))
            .on(context_menu, move |_| {
                ui.explorer_modifiers(false, false);
                if let Some(path) = &path {
                    menu.send(Action::File(FileAction::Menu(path.clone())))
                }
            })
            .fill(
                button
                    .focus(FocusMode::Programmatic)
                    .pressed(selected)
                    .on_press(move || {
                        let (toggle, range) = ui.tree_press.get_untracked();
                        ui.explorer_modifiers(false, false);
                        if ui.tree_suppress.get_untracked() {
                            return;
                        }
                        if let Some(path) = tree_path(&action) {
                            bus.send(Action::File(FileAction::Click(path.clone(), toggle, range)));
                        } else {
                            bus.send(action.clone());
                        }
                    }),
            )
    });
    view()
        .class(ui.tree_drop.map(|target| {
            match target {
                Some((None, true, _)) => "tree scroll tree-copy",
                Some((None, false, _)) => "tree scroll tree-move",
                _ => "tree scroll",
            }
            .to_owned()
        }))
        .role(Role::Group)
        .name("Explorer files")
        .node_ref(ui.tree_node)
        .on(resize, move |_| {
            set(ui.tree_bounds, None);
            resize_bus.send(Action::Resize);
        })
        .on(glory::render::EventKind::Scroll, move |event| {
            if let Event::Scroll { y, .. } = event {
                set(ui.tree_offset, y);
            }
        })
        .focus(FocusMode::TabStop)
        .on(focus_changed, move |event| {
            if let Event::FocusChanged(active) = event {
                owner.set(active.then(|| {
                    let token = std::sync::Arc::new(());
                    focus.field_focus(Focus::Explorer, &token);
                    token
                }));
            }
        })
        .fill(items)
}

fn terminal_tint(color: &str) -> Color {
    let index = crate::terminal_style::COLORS
        .iter()
        .position(|&name| name == color)
        .unwrap_or(7);
    let (r, g, b) = devet_terminal::indexed_rgb(index as u8);
    Color(r, g, b, 255)
}

type RowIcons = (Cage<file_icon_ui::Style>, ProductIcons);
fn item_button(i: Item, bus: Bus, icons: Option<RowIcons>) -> sapid::Button {
    if matches!(i.action, Action::TerminalProfile(..)) {
        return terminal_profiles::button(i, bus);
    }
    let (button, action) = item_control(i, icons);
    button.on_press(move || bus.send(action.clone()))
}

fn item_control(i: Item, icons: Option<RowIcons>) -> (sapid::Button, Action) {
    let active = if i.active { " current" } else { "" };
    let kind = if matches!(
        &i.action,
        Action::GitRemote(..) | Action::GitRemoteEdit(..) | Action::GitRemoteNotice
    ) {
        " remote-choice"
    } else if matches!(
        &i.action,
        Action::TermRecent(_, _, crate::app::RecentOp::Edit)
    ) {
        " recent-entry"
    } else {
        ""
    };
    let class = format!("item depth-{}{active}{kind}", i.depth.min(12));
    let mut detail = text().class("detail").content(i.detail);
    if matches!(
        &i.action,
        Action::GitRefEdit(..)
            | Action::LocalPick(_)
            | Action::GitStash(..)
            | Action::GitRefNotice
            | Action::RepositoryTerminal(..)
            | Action::File(FileAction::Request(..) | FileAction::Batch(..))
    ) {
        // The full ref in the detail repeats the short name in the label.
        // Keep at least half of the row available for the user's input.
        detail = detail.style(Style::new().max_width(glory::style::Limit::Percent(46.)));
    }
    let mark: Box<dyn Widget> = match (icons, &i.action) {
        (Some((_, product_icons)), Action::TerminalAppearance(_, _)) if i.icon != "term-swatch" => {
            let id = i.icon.clone();
            let fallback = if id == "refresh" || id == "rename" {
                glyph(&id)
            } else {
                glyph(crate::terminal_style::fallback_icon(&id))
            };
            Box::new(product::picture(
                product_icons,
                id,
                16.,
                |style| style.foreground,
                move || text().class("glyph").content(fallback),
            ))
        }
        (Some((icons, _)), Action::Open(path, _)) => Box::new(file_icon_ui::file(
            icons,
            path.clone(),
            crate::app::file_language(path),
            i.icon.clone(),
        )),
        (Some((icons, _)), Action::Toggle(path)) => Box::new(file_icon_ui::folder(
            icons,
            path.clone(),
            i.icon == "expanded",
        )),
        _ => {
            let mark = text().class(format!("glyph i-{}", i.icon));
            Box::new(if i.icon == "term-swatch" {
                mark.style(Style::new().color(terminal_tint(&i.label)))
                    .content("●")
            } else {
                mark.content(glyph(&i.icon))
            })
        }
    };
    let button = sapid::button();
    let button = if matches!(&i.action, Action::PasteRemember(_)) {
        button.pressed(i.icon == "ref-on")
    } else {
        button
    };
    let button = button
        .unstyled()
        .enabled(
            !matches!(
                i.icon.as_str(),
                "review-disabled" | "workspace-edit-disabled"
            ) && !matches!(
                &i.action,
                Action::DebugStepNotice
                    | Action::GitRemoteNotice
                    | Action::GitRefNotice
                    | Action::TerminalHistoryNotice
            ),
        )
        .class(class)
        .name(i.label.clone())
        .fill((mark, text().class("label").content(i.label), detail));
    (button, i.action)
}

fn tabs(ui: Ui, bus: &Bus) -> impl Widget {
    let bus = bus.clone();
    each(ui.tabs).key(Clone::clone).seed(move |t| {
        let select = bus.clone();
        let close = bus.clone();
        let class = format!(
            "tab{}{}",
            if t.active { " active" } else { "" },
            if t.dirty { " dirty" } else { "" }
        );
        let mut row = view().class(class);
        if t.active {
            row = row.node_ref(ui.active_tab);
        }
        row.fill((
            sapid::button()
                .unstyled()
                .class(format!("tab-label i-{}", icon(&t.title)))
                .name(t.title.clone())
                .fill((
                    file_icon_ui::file(
                        ui.file_icons,
                        t.path.unwrap_or_else(|| PathBuf::from(&t.title)),
                        t.language,
                        icon(&t.title).into(),
                    ),
                    text().content(t.title),
                ))
                .on_press(move || select.send(Action::Select(t.id))),
            sapid::button()
                .unstyled()
                .class("close i-close")
                .name("Close tab")
                .fill(product::symbol(
                    ui.product_icons,
                    if t.dirty { "close-dirty" } else { "close" },
                    if t.dirty { "●" } else { "×" },
                ))
                .on_press(move || close.send(Action::Close(t.id))),
        ))
    })
}

fn field(
    node: Node,
    value: Cage<String>,
    hint: &'static str,
    bus: &Bus,
    target: Focus,
) -> impl Widget {
    field_with_prompt(node, value, hint.into(), bus, target)
}

fn field_with_prompt(
    node: Node,
    value: Cage<String>,
    hint: glory::Vary<String>,
    bus: &Bus,
    target: Focus,
) -> impl Widget {
    tracked_field(node, value, hint, bus, target, None)
}

fn tracked_field(
    node: Node,
    value: Cage<String>,
    hint: glory::Vary<String>,
    bus: &Bus,
    target: Focus,
    focused: Option<Cage<bool>>,
) -> sapid::TextField {
    let bus = bus.clone();
    let on_focus = bus.clone();
    // A field may gain and lose focus before the app drains its queue.
    // Invalidate that focus notification on blur or when the field unmounts.
    let focus_owner = std::cell::Cell::new(None);
    // Sapid reconciles a controlled input before the next app queue drain.
    // Commit in this host tick, or reconciliation restores the previous text
    // and clamps the caret one character behind on every keystroke.
    let changed = move |s: String| {
        if value.with_untracked(|old| old != &s) {
            set(value, s);
            bus.send(Action::FieldChanged(target));
        }
    };
    sapid::text_field()
        .on(focus_changed, move |event| {
            if let Event::FocusChanged(active) = event {
                if let Some(state) = focused {
                    set(state, active);
                }
                focus_owner.set(active.then(|| {
                    let owner = std::sync::Arc::new(());
                    on_focus.field_focus(target, &owner);
                    owner
                }));
            }
        })
        .unstyled()
        .node_ref(node)
        .name(hint.clone())
        .class("field")
        .placeholder(hint)
        .value(value)
        .on_value_change(changed.clone())
        .on_commit(changed)
}

fn sidebar(ui: Ui, bus: &Bus) -> impl Widget {
    let tool = toolbar(ui.product_icons);
    view().class("sidebar").fill((
        ui.scm.sidebar(bus),
        ui.debug.sidebar(bus),
        ui.tools.jobs.sidebar(bus, ui.product_icons),
        view().class("files").fill((
            view().class("sidehead").fill((
                text().class("heading").content("Explorer"),
                tool(bus, "new", "New File in Workspace", "fileNew"),
                tool(bus, "folder-new", "New Folder", "fileFolder"),
                tool(bus, "file-actions", "File Actions", "fileActions"),
                tool(bus, "refresh", "Refresh Explorer", "refresh"),
                tool(bus, "collapse", "Collapse Folders", "collapse"),
            )),
            sapid::button()
                .unstyled()
                .class(ui.tree_drop.map(|target| {
                    match target {
                        Some((None, true, _)) => "project tree-copy",
                        Some((None, false, _)) => "project tree-move",
                        _ => "project",
                    }
                    .to_owned()
                }))
                .name("Toggle project")
                .fill((
                    file_icon_ui::root(ui.file_icons, ui.tree_root, ui.layout),
                    text().content(ui.tree_drop.map(move |target| {
                        let Some((_, copy, count)) = target else {
                            return ui.root.get();
                        };
                        let verb = if *copy { "Copy" } else { "Move" };
                        let suffix = if *count == 1 { "" } else { "s" };
                        format!("{verb} {count} item{suffix} · {}", ui.root.get())
                    })),
                ))
                .on_press({
                    let bus = bus.clone();
                    move || bus.send(Action::Cmd("root".into()))
                }),
            explorer_tree(ui, bus),
            ui.outline.widget(bus),
            ui.timeline.widget(bus, ui.product_icons),
        )),
        search_ui::pane(ui, bus),
    ))
}

#[path = "terminal_history_ui.rs"]
mod terminal_history;
pub(super) use terminal_history::{terminal_history_rows, terminal_output_rows};
#[path = "terminal_recent_ui.rs"]
mod terminal_recent;
pub(super) use terminal_recent::{recent_edit_rows, recent_page_rows, recent_rows};
#[path = "terminal_profiles_ui.rs"]
mod terminal_profiles;
pub(crate) use terminal_profiles::terminal_profile_rows;
#[cfg(test)]
#[path = "review_tree_ui_tests.rs"]
mod review_tree_tests;
#[path = "terminal_quick_ui.rs"]
mod terminal_quick;
#[cfg(test)]
#[path = "terminal_send_ui_tests.rs"]
mod terminal_send_tests;

fn paste_review(ui: Ui) -> bool {
    ui.choices.with(|rows| {
        rows.last()
            .is_some_and(|row| matches!(row.action, Action::PasteRemember(_)))
    })
}

pub(crate) fn refactor_preview(i: &Item) -> Option<(String, String)> {
    let Action::Cmd(cmd) = &i.action else {
        return None;
    };
    if cmd == "applyRename" {
        return Some(("previewRename".into(), "Preview Rename".into()));
    }
    let id = cmd.strip_prefix("applyCodeAction:")?;
    Some((
        format!("previewCodeAction:{id}"),
        format!("Preview {}", i.label),
    ))
}

fn edit_review(ui: Ui) -> bool {
    ui.choices.with(|rows| {
        rows.get(2)
            .is_some_and(|row| matches!(row.action, Action::ReviewEdit(..)))
    })
}

fn workspace_review(ui: Ui) -> bool {
    ui.choices.with(|rows| {
        rows.get(1).is_some_and(|item| {
            matches!(
                item.icon.as_str(),
                "workspace-edit" | "workspace-edit-disabled"
            ) && matches!(item.action, Action::Review(_, true))
        })
    })
}

fn edit_instructions(ui: Ui) -> String {
    let grouped = ui.choices.with(|rows| {
        rows.last()
            .is_some_and(|row| matches!(row.action, Action::ReviewGroup(..)))
    });
    let group = if grouped { " · G Group" } else { "" };
    let title = if workspace_review(ui) {
        "Workspace Changes · May change files on disk\n"
    } else {
        "Review edits · "
    };
    format!("{title}Space Toggle · ← → Fold{group} · D Diff")
}

fn edit_diff(ui: Ui) -> bool {
    ui.choices.with(|rows| {
        rows.first()
            .is_some_and(|row| matches!(row.action, Action::ReviewBack(_)))
    })
}

fn review_diff_tabs(ui: Ui, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    view()
        .name("Review Diff Tabs")
        .class(ui.review_tabs.map(|tabs| {
            if tabs.is_empty() {
                "hidden"
            } else {
                "review-diff-tabs"
            }
            .to_owned()
        }))
        // The ticket participates in the key even if the file list is unchanged.
        .fill(each(ui.review_tabs).key(Clone::clone).seed(move |tab| {
            let ReviewTab {
                id,
                file,
                label,
                active,
            } = tab;
            let choose = send.clone();
            let close = send.clone();
            let entry = if active {
                view()
                    .class("review-diff-tab active")
                    .node_ref(ui.active_review_tab)
            } else {
                view().class("review-diff-tab")
            };
            let caption = match label.char_indices().rev().nth(17) {
                Some((i, _)) if i > 0 => format!("…{}", &label[i..]),
                _ => label.clone(),
            };
            entry.fill((
                sapid::button()
                    .unstyled()
                    .class("review-diff-show")
                    .focus(glory::render::FocusMode::Programmatic)
                    .name(format!("Show Diff Tab {label}"))
                    .pressed(active)
                    .label(caption)
                    .on_press(move || choose(Action::ReviewTab(id, file, false))),
                sapid::button()
                    .unstyled()
                    .class("review-diff-close")
                    .focus(glory::render::FocusMode::Programmatic)
                    .name(format!("Close Diff Tab {label}"))
                    .label("×")
                    .on_press(move || close(Action::ReviewTab(id, file, true))),
            ))
        }))
}

fn review_diff_hunks(ui: Ui, send: impl Fn(Action) + Clone + 'static) -> impl Widget {
    each(
        ui.review_hunks
            .map(|value| value.iter().copied().collect::<Vec<_>>()),
    )
    .key(Clone::clone)
    .seed(move |(id, current, total)| {
        let control = |name: &'static str, label: &'static str, step: i8| {
            let send = send.clone();
            sapid::button()
                .unstyled()
                .class("review-diff-hunk")
                .focus(glory::render::FocusMode::Programmatic)
                .name(name)
                .label(label)
                .on_press(move || send(Action::ReviewHunk(id, step)))
        };
        let position = if current == 0 {
            format!("All · {total}")
        } else {
            format!("{current} / {total}")
        };
        view().class("review-diff-hunks").fill((
            text().class("review-diff-count").content(position),
            control("Previous Change", "↑ Prev (P)", -1),
            control("Next Change", "↓ Next (N)", 1),
            control("Show All Changes", "All (A)", 0).pressed(current == 0),
        ))
    })
}

fn edit_toggle(
    i: Item,
    expanded: Option<bool>,
    diff: bool,
    send: impl Fn(Action) + Clone + 'static,
) -> impl Widget {
    let Action::ReviewEdit(id, key) = i.action else {
        unreachable!("only review checkboxes have tree controls")
    };
    let state = match i.icon.as_str() {
        "ref-on" => sapid::CheckState::Checked,
        "ref-mixed" => sapid::CheckState::Mixed,
        _ => sapid::CheckState::Unchecked,
    };
    let class = format!(
        "review-edit-row edit-depth-{}{}{}",
        i.depth,
        if expanded.is_some() { " foldable" } else { "" },
        if i.active { " current" } else { "" }
    );
    // All three actions are siblings. Expanding a group or inspecting an edit
    // must never implicitly toggle the selection.
    let fold = expanded.map(|open| {
        let send = send.clone();
        let verb = if open { "Collapse" } else { "Expand" };
        sapid::button()
            .unstyled()
            .class("review-fold")
            .focus(glory::render::FocusMode::Programmatic)
            .name(format!("{verb} {}", i.label))
            .label(if open { "▾" } else { "▸" })
            .on_press(move || send(Action::ReviewFold(id, key, !open)))
    });
    let inspect = diff.then(|| {
        let send = send.clone();
        sapid::button()
            .unstyled()
            .class("review-open-diff")
            .focus(glory::render::FocusMode::Programmatic)
            .name(format!("Open Diff for {}", i.label))
            .label("Diff")
            .on_press(move || send(Action::ReviewDiff(id, key)))
    });
    view().class(class).fill((
        fold,
        sapid::mixed_checkbox()
            .unstyled()
            .class("review-edit-check")
            .focus(glory::render::FocusMode::Programmatic)
            .state(state)
            .label(format!("{}    {}", i.label, i.detail))
            .name(i.label)
            .on_state_change(move |_| send(Action::ReviewEdit(id, key))),
        inspect,
    ))
}

fn palette_items(ui: Ui, bus: &Bus) -> impl Widget {
    let bus = bus.clone();
    each(ui.choices)
        .key(Clone::clone)
        .seed(move |i| -> Box<dyn Widget> {
            if let Some((cmd, name)) = refactor_preview(&i) {
                let apply = item_button(i, bus.clone(), Some((ui.file_icons, ui.product_icons)));
                let send = bus.clone();
                Box::new(
                    view().class("code-action-row").fill((
                        apply,
                        sapid::button()
                            .unstyled()
                            .class("code-action-preview")
                            .name(name)
                            .label("Preview")
                            .on_press(move || send.send(Action::Cmd(cmd.clone()))),
                    )),
                )
            } else if let Action::ReviewEdit(_, key) = i.action {
                let (expanded, diff) = ui
                    .review_tree
                    .with_untracked(|tree| tree.get(&key).copied().unwrap_or_default());
                let bus = bus.clone();
                Box::new(edit_toggle(i, expanded, diff, move |action| {
                    bus.send(action)
                }))
            } else if matches!(&i.action, Action::TerminalQuick(..)) {
                let bus = bus.clone();
                Box::new(terminal_quick::row(ui.product_icons, i, move |a| {
                    bus.send(a)
                }))
            } else {
                Box::new(item_button(
                    i,
                    bus.clone(),
                    Some((ui.file_icons, ui.product_icons)),
                ))
            }
        })
}

fn palette(ui: Ui, bus: &Bus) -> impl Widget {
    let tabs_bus = bus.clone();
    let hunks_bus = bus.clone();
    view()
        .class(ui.palette.map(move |mode| {
            if mode.is_empty() {
                "overlay"
            } else if mode == "review" && paste_review(ui) {
                "overlay visible reviewing term-paste"
            } else if mode == "review" && workspace_review(ui) {
                "overlay visible reviewing edit-review workspace-edit"
            } else if mode == "review" && edit_diff(ui) {
                "overlay visible reviewing edit-review edit-diff"
            } else if mode == "review" && edit_review(ui) {
                "overlay visible reviewing edit-review"
            } else if mode == "review" {
                "overlay visible reviewing"
            } else if mode == "termHistory" {
                "overlay visible term-history"
            } else if mode == "termQuick" {
                "overlay visible term-quick"
            } else if mode == "termShowQuickFixes" {
                "overlay visible term-fixes"
            } else if matches!(mode.as_str(), "termProfileNew" | "termProfilePanel" | "termProfileEditor" | "termProfileDefault" | "termProfileSplit") {
                "overlay visible term-profiles"
            } else if mode == "termHistoryOutput" {
                "overlay visible reviewing term-history-output"
            } else if matches!(mode.as_str(), "termRecentOutput" | "termRecentSource" | "termRecentMultiline") {
                "overlay visible reviewing term-history-output recent-page"
            } else if mode == "termRecentEdit" {
                ui.choices.with(|rows| {
                    use crate::app::RecentOp;
                    if rows.iter().any(|row| matches!(row.action, Action::TermRecent(_, _, RecentOp::Output))) {
                        "overlay visible term-history term-recent editing-recent editing-output"
                    } else if rows.iter().any(|row| matches!(row.action, Action::TermRecent(_, _, RecentOp::Pin))) {
                        "overlay visible term-history term-recent editing-recent"
                    } else {
                        "overlay visible term-history term-recent editing-recent editing-file"
                    }
                })
            } else if matches!(mode.as_str(), "termRecentCommand" | "termRecentDirectory" | "termSendSequence") {
                "overlay visible term-history term-recent"
            } else if mode == "gitFetchResults" {
                "overlay visible fetch-report"
            } else {
                "overlay visible"
            }
            .to_owned()
        }))
        .fill(
            view().class("picker").fill((
                view().class("prompt").fill((
                    text().class("glyph i-search").content(ui.palette.map(|mode| {
                        glyph(match mode.as_str() {
                            "termRename" | "termRecentEdit" => "rename",
                            "termSendSequence" => "keyboard",
                            "termShowQuickFixes" => "term-fix",
                            "termQuick" | "termToggleVisibility" => "terminal",
                            _ => "search",
                        }).to_string()
                    })),
                    field_with_prompt(
                        ui.picker_node,
                        ui.filter,
                        ui.palette.map(|mode| match mode.as_str() {
                            "termSendSequence" => r"Enter sequence (\n, \r, \xHH)…",
                            "editorTheme" => "Preview color theme…",
                            "fileIconTheme" => "Preview file icon theme…",
                            "productIconTheme" => "Preview product icon theme…",
                            "extensions" | "extensionsEnabled" | "extensionsDisabled" => "Filter by name, ID, @enabled or @disabled…",
                            "extensionDetails" => "Filter extension actions and themes…",
                            "extensionConfirm" => "Choose Cancel or Uninstall",
                            "extensionBusy" => "Working… Esc to close",
                            "termQuick" => "Filter terminals by name or number…",
                            "termToggleVisibility" => "Filter command decorations…",
                            "termShowQuickFixes" => "Filter commands, links or ports…",
                            "termProfileNew" | "termProfilePanel" | "termProfileEditor" | "termProfileSplit" | "termProfileDefault" => "Filter profiles by name or path…",
                            "termRecentCommand" => "Filter recent commands…",
                            "termRecentDirectory" => "Filter recent directories…",
                            "termRecentEdit" => "Edit command before running…",
                            "localHistoryCreate" | "localHistoryRename" => "Local history entry name",
                            "localHistoryFiles" => "Filter history files…",
                            "localHistoryEntries" => "Filter saved versions…",
                            "localHistoryActions" => "Filter version actions…",
                            _ => "Type to filter…",
                        }.to_owned()).into(),
                        bus,
                        Focus::Palette,
                    ),
                    terminal_recent::fuzzy_button(ui, bus),
                    terminal_recent::source_button(ui, bus),
                    text().class("key").content("Esc"),
                )),
                text()
                    .class("picker-title")
                    .content(ui.palette.map(move |mode| {
                        if mode == "commands" {
                            "Commands".to_string()
                        } else if mode == "fileIconTheme" {
                            "File Icon Theme".into()
                        } else if mode == "productIconTheme" {
                            "Product Icon Theme".into()
                        } else if mode.starts_with("extension") {
                            match mode.as_str() {
                                "extensionsEnabled" => "Enabled Extensions",
                                "extensionsDisabled" => "Disabled Extensions",
                                "extensionDetails" => "Manage Local Extension",
                                "extensionConfirm" => "Uninstall Extension?",
                                "extensionBusy" => "Local Extensions",
                                _ => "Installed Extensions",
                            }.to_string()
                        } else if mode.starts_with("localHistory") {
                            match mode.as_str(){
                                "localHistoryCreate"=>"Local History · Create Entry from Saved File",
                                "localHistoryRename"=>"Local History · Rename Entry",
                                "localHistoryFiles"=>"Local History · Select File",
                                "localHistoryEntries"=>"Local History · Select Version",
                                _=>"Local History · Entry Actions",
                            }.to_string()
                        } else if mode == "snippets" {
                            "Insert Snippet".into()
                        } else if mode == "codeLens" {
                            "CodeLens commands".into()
                        } else if mode == "documentLinks" {
                            "Document links".into()
                        } else if mode == "crumbFiles" {
                            "Browse Files    ·    ← → Navigate    ·    Ctrl+Enter Open to Side"
                                .into()
                        } else if mode == "crumbSymbols" {
                            "Browse Symbols    ·    ← → Change breadcrumb".into()
                        } else if mode == "review" && paste_review(ui) {
                            "Paste into Terminal   ·   PgUp / PgDn Scroll".into()
                        } else if mode == "review" && edit_diff(ui) {
                            "File Diff · Tab Switch · W Close · Esc Back".into()
                        } else if mode == "review" && edit_review(ui) {
                            edit_instructions(ui)
                        } else if mode == "review" {
                            "Review and confirm    ·    PgUp / PgDn to scroll".into()
                        } else if mode == "termToggleVisibility" {
                            "Terminal decorations   ·   Space or Enter toggles and saves   ·   Esc closes".into()
                        } else if mode == "termShowQuickFixes" {
                            "Terminal Quick Fixes   ·   Enter Review   ·   Esc Close".into()
                        } else if mode == "termRename" {
                            "Enter terminal name   ·   Enter Apply   ·   Esc Cancel".into()
                        } else if mode == "termChangeIcon" {
                            "Change terminal icon   ·   Type to filter".into()
                        } else if mode == "termChangeColor" {
                            "Select a color for the terminal".into()
                        } else if mode == "termSendSequence" {
                            "Send Sequence to Terminal   ·   Enter Send   ·   Esc Cancel".into()
                        } else if mode == "termQuick" {
                            "Switch Terminal".into()
                        } else if mode == "termProfilePanel" {
                            "New Terminal in Panel With Profile".into()
                        } else if mode == "termProfileEditor" {
                            "New Terminal in Editor With Profile".into()
                        } else if mode == "termProfileNew" {
                            "New Terminal With Profile".into()
                        } else if mode == "termProfileSplit" {
                            "Split Terminal With Profile".into()
                        } else if mode == "termProfileDefault" {
                            "Select Default Terminal Profile".into()
                        } else if mode == "termHistory" {
                            "Command History   ·   Enter Jump   ·   Ctrl+Enter View Output".into()
                        } else if mode == "termHistoryOutput" {
                            "Command Output   ·   ↑ ↓ Select   ·   Enter Choose   ·   PgUp / PgDn Scroll   ·   Esc Back".into()
                        } else if matches!(mode.as_str(), "termRecentOutput" | "termRecentSource" | "termRecentMultiline") {
                            let title = match mode.as_str() {
                                "termRecentOutput" => "Command Output",
                                "termRecentSource" => "Shell History File",
                                _ => "Multiline Command",
                            };
                            let access = if mode == "termRecentMultiline" { "Preview" } else { "Read only" };
                            format!("{title}   ·   {access}   ·   ↑ ↓ Select   ·   PgUp / PgDn Scroll   ·   Esc Back")
                        } else if matches!(mode.as_str(), "termRecentCommand" | "termRecentDirectory") {
                            terminal_recent::list_title(ui, mode == "termRecentCommand")
                        } else if mode == "termRecentEdit" {
                            ui.choices.with(|rows| {
                                let action = rows.iter().find(|item| item.active)
                                    .map_or("Run", |item| item.label.as_str());
                                format!("Edit Command   ·   Enter {action}   ·   ↑ ↓ Select Action   ·   Esc Back")
                            })
                        } else if mode == "launchProfiles" {
                            "Select a launch configuration".into()
                        } else if mode == "symbols" {
                            "Go to Symbol in Editor".into()
                        } else if mode == "workspaceSymbols" {
                            "Go to Symbol in Workspace".into()
                        } else if mode == "tasks" {
                            "Select a task to review".into()
                        } else if mode == "tests" {
                            "Go to Rust test".into()
                        } else if mode == "hover" {
                            "Symbol information".into()
                        } else if mode == "codeActions" {
                            "Code Actions · Enter Apply · Shift+Enter Preview".into()
                        } else if mode == "debugMemory" {
                            "Inspect Memory · Variables and Watch".into()
                        } else if mode == "debugInstructions" {
                            "Instruction Breakpoints".into()
                        } else if mode == "debugInstructionActions" {
                            "Edit Instruction Breakpoint".into()
                        } else if mode == "debugExceptions" {
                            "Exception Filters".into()
                        } else if mode == "debugExceptionActions" {
                            "Edit Exception Filter".into()
                        } else if mode == "debugDataBreak" {
                            "Add Data Breakpoint · Variables and Watch".into()
                        } else if mode == "debugDataAccess" {
                            "Choose Data Breakpoint Access".into()
                        } else if mode == "debugAttach" {
                            "Attach to Process · PID".into()
                        } else if mode == "debugAddFunction" {
                            "Add Function Breakpoint".into()
                        } else if mode == "debugFunctionName" {
                            "Rename Function Breakpoint".into()
                        } else if mode == "debugFunctions" {
                            "Function Breakpoints".into()
                        } else if mode == "debugFunctionActions" {
                            "Edit Function Breakpoint".into()
                        } else if mode == "debugConsole" {
                            "Debug Console · Evaluate in the selected frame".into()
                        } else if mode == "debugStepIntoTarget" {
                            "Step Into Target · Choose a call in the selected frame".into()
                        } else if mode == "debugVariablesPick" {
                            "Variables · Filter by name, value, type, expression or scope".into()
                        } else if mode == "debugLazyMode" {
                            "Lazy Variable Evaluation · Choose Auto, On or Off".into()
                        } else if mode == "debugVariableMenu" {
                            "Variable Actions · Type to filter".into()
                        } else if mode == "debugSetValue" {
                            "Set Value · Choose a variable or watch".into()
                        } else if mode == "debugValue" {
                            "Set Value · Enter to apply".into()
                        } else if mode == "debugWatchEdit" {
                            "Watch Expression · Enter to apply".into()
                        } else if mode == "debugWatchPick" {
                            "Watch Expressions · Type to filter".into()
                        } else if mode == "debugWatchTree" {
                            "Watch · Filter by expression, path, type or value".into()
                        } else if mode == "debugWatchMenu" {
                            "Watch Actions · Type to filter".into()
                        } else if mode == "debugStackPick" {
                            "Call Stack · Filter by function, source or frame number".into()
                        } else if mode == "debugScriptPick" {
                            "Loaded Scripts · Filter by name, path, origin or reference".into()
                        } else if mode == "debugTrigger" {
                            "Wait for Breakpoint · Replaces conditions, hit counts and log messages"
                                .into()
                        } else if mode == "debugCondition" {
                            "Breakpoint condition · empty to clear".into()
                        } else if mode == "debugHitCount" {
                            "Breakpoint hit count · empty to clear".into()
                        } else if mode == "debugLogPoint" {
                            "Logpoint message · empty to clear".into()
                        } else if mode == "fileActions" {
                            "Explorer · File actions".into()
                        } else if mode == "fileNew" {
                            "New file · Enter a workspace-relative path".into()
                        } else if mode == "fileFolder" {
                            "New folder · Enter a workspace-relative path".into()
                        } else if mode == "fileCopy" {
                            "Duplicate · Enter a workspace-relative destination".into()
                        } else if mode == "fileRename" {
                            "Rename or move · Enter a workspace-relative path".into()
                        } else if mode == "rename" {
                            "Rename Symbol · Enter Apply · Shift+Enter Preview".to_string()
                        } else if mode == "references" {
                            "References".to_string()
                        } else if mode == "mergeDrafts" {
                            "Move result to an untitled editor · Leave merge history behind".into()
                        } else if mode == "mergeActions" {
                            "Merge actions".into()
                        } else if mode == "mergeListUnresolved" {
                            "Unresolved conflicts · Filter by line or text".into()
                        } else if mode == "mergeListAutomatic" {
                            "Non-conflicting changes · Open a read-only preview".into()
                        } else if mode == "gitRepositoryTerminal" {
                            "Open Repository in Terminal".into()
                        } else if mode == "gitRepositories" {
                            "Switch Repository · Search by path or branch".into()
                        } else if mode == "gitRemotes" {
                            "Git Remotes · Choose an operation".into()
                        } else if mode == "gitAddRemote" {
                            "Add Remote · Enter a remote name".into()
                        } else if mode == "gitAddRemoteUrl" {
                            "Add Remote · URL or absolute path · Omit credentials".into()
                        } else if mode == "gitRenameRemote" {
                            "Rename Remote · Choose a remote".into()
                        } else if mode == "gitRenameRemoteName" {
                            "Rename Remote · Enter the new name".into()
                        } else if mode == "gitRemoveRemote" {
                            "Remove Remote · Choose a local remote configuration".into()
                        } else if mode == "gitFetchAll" {
                            "Fetch All · Checking configured remotes".into()
                        } else if mode == "gitFetchRef" {
                            "Fetch Branch · Choose a remote".into()
                        } else if mode == "gitFetchBranch" {
                            "Fetch Branch · Choose or enter a remote branch".into()
                        } else if mode == "gitFetchPrune" {
                            "Fetch and Prune · Choose a remote · Review deletions separately".into()
                        } else if mode == "gitFetchResults" {
                            "Fetch Results · Filter by remote, status or branch · Esc to close"
                                .into()
                        } else if mode == "gitFetchFrom" {
                            "Fetch From · Choose a remote".into()
                        } else if mode == "gitPushTo" {
                            "Push To · Choose a remote · Keep the current upstream".into()
                        } else if mode == "gitPublish" {
                            "Publish Branch · Choose a remote to track".into()
                        } else if mode == "gitPullFrom" {
                            "Pull From · Choose a remote · Fast-forward only".into()
                        } else if mode == "gitPushTarget" {
                            "Push To · Choose or enter a destination branch".into()
                        } else if mode == "gitPublishTarget" {
                            "Publish Branch · Choose or enter an upstream branch".into()
                        } else if mode == "gitPullSource" {
                            "Pull From · Choose or enter a branch · Fast-forward only".into()
                        } else if mode.starts_with("gitStash") {
                            match mode.as_str() {
                                "gitStashMenu" => "Stash · Choose an operation",
                                "gitStash" => "Stash tracked changes · Optional message",
                                "gitStashIncludeUntracked" => {
                                    "Stash including untracked files · Optional message"
                                }
                                "gitStashStaged" => "Stash staged changes · Optional message",
                                "gitStashView" => "View stash · Choose an entry to preview",
                                "gitStashApply" => "Apply stash · Restore and keep the entry",
                                "gitStashPop" => "Pop stash · Restore before removing the entry",
                                "gitStashDrop" => "Drop stash · Choose an entry to delete",
                                _ => "Stash · Checking repository…",
                            }
                            .into()
                        } else if mode == "gitRebase" {
                            "Rebase onto · Choose a branch, tag or commit ID".into()
                        } else if mode == "gitMerge" {
                            "Merge into current branch · Choose a branch, tag or commit ID".into()
                        } else if mode == "gitCherryPick" {
                            "Cherry-pick · Choose a branch tip, tag or commit ID".into()
                        } else if mode == "gitIntegrationCheck" {
                            "Git · Checking the current operation".into()
                        } else if mode == "gitSyncCheck" {
                            "Git · Checking local upstream configuration · Esc to cancel".into()
                        } else if mode == "gitCheckoutDetached" {
                            "Checkout Detached · Choose a branch, tag or commit ID".into()
                        } else if mode == "gitReturnBranch" {
                            "Return to Previous Branch · Check local history".into()
                        } else if mode == "gitBranchFrom" {
                            "Create Branch From · Choose a reference or enter a commit ID".into()
                        } else if mode == "gitCreateTag" {
                            "Create Tag · Choose a reference or enter a commit ID".into()
                        } else if mode == "gitRenameBranch" {
                            "Rename Branch · Choose a local branch".into()
                        } else if mode == "gitDeleteTag" {
                            "Delete Local Tag · Choose a tag".into()
                        } else if mode == "gitBranchFromName" {
                            "Create and switch to branch · Enter a new branch name".into()
                        } else if mode == "gitRenameBranchName" {
                            "Rename Branch · Enter a new branch name".into()
                        } else if mode == "gitCreateTagName" {
                            "Create Tag · Enter a new tag name".into()
                        } else if mode == "gitTagMessage" {
                            "Optional tag message · Press Enter with no text for a lightweight tag"
                                .into()
                        } else if mode == "gitHistoryRefs" {
                            "History References    ·    Enter Toggle    ·    Ctrl+Enter Apply"
                                .into()
                        } else if mode == "gitCompareCommits" {
                            "Compare Commits · Choose base, then target · Search loaded history"
                                .into()
                        } else if mode == "gitBranches" {
                            "Switch branch · Local and remote".into()
                        } else if mode == "gitCreate" {
                            "Create and switch to a new branch".into()
                        } else if mode == "recent" {
                            "Open Recent Folder".into()
                        } else if mode == "gitDelete" {
                            "Delete a merged local branch".into()
                        } else {
                            "Go to File".to_string()
                        }
                    })),
                terminal_profiles::controls(ui, bus),
                review_diff_tabs(ui, move |action| tabs_bus.send(action)),
                review_diff_hunks(ui, move |action| hunks_bus.send(action)),
                view()
                    .class(ui.palette.map(|mode| {
                        if mode == "termSendSequence" { "profile-preview scroll" } else { "review-description scroll" }.to_owned()
                    }))
                    .node_ref(ui.review_node)
                    .fill(
                        view()
                            .class("review-text")
                            .fill(text().class(ui.palette.map(|mode| {
                                if mode == "termSendSequence" { "profile-path" } else { "review-body" }.to_owned()
                            })).content(ui.review)),
                    ),
                view()
                    .class("choices scroll")
                    .node_ref(ui.choices_node)
                    .fill(palette_items(ui, bus)),
                terminal_quick::shortcuts(ui),
                terminal_profiles::preview(ui),
                view()
                    .class("fetch-detail scroll")
                    .fill(
                        view()
                            .class("review-text")
                            .fill(text().content(ui.choices.map(|rows| {
                                rows.iter()
                                    .find(|r| {
                                        r.active && matches!(r.action, Action::GitFetchDetail(..) | Action::TerminalFix(..))
                                    })
                                    .filter(|r| {
                                        if matches!(r.action, Action::TerminalFix(..)) {
                                            r.label.chars().count() > 23 || r.detail.chars().count() > 15
                                        } else {
                                            r.label.chars().count() > 50 || r.detail.chars().count() > 65
                                        }
                                    })
                                    .map(|r| format!("{}\n{}", r.label, r.detail))
                                    .unwrap_or_default()
                            }))),
                    ),
                text()
                    .class(ui.choices.map(|v| {
                        if v.is_empty() {
                            "empty".to_string()
                        } else {
                            "hidden".to_string()
                        }
                    }))
                    .content("No results"),
            )),
        )
}

fn pane(ui: Ui, bus: &Bus, right: bool) -> impl Widget {
    let resize_bus = bus.clone();
    let (class, code, ime, viewport, cmd) = if right {
        (
            "pane right-pane",
            ui.peer_code,
            ui.peer_input,
            ui.peer,
            "rightPane",
        )
    } else {
        ("pane left-pane", ui.code, ui.input, ui.viewport, "leftPane")
    };
    let focus = bus.clone();
    let crumb_bus = bus.clone();
    let crumbs = each(ui.crumbs[right as usize])
        .key(Clone::clone)
        .seed(move |item| {
            let bus = crumb_bus.clone();
            let class = match item.icon.as_str() {
                "symbol" => "crumb crumb-symbol",
                "file" => "crumb crumb-file",
                _ => "crumb",
            };
            let label = if item.depth == 0 {
                item.label.clone()
            } else {
                format!("›   {}", item.label)
            };
            sapid::button()
                .unstyled()
                .name(item.detail.clone())
                .class(class)
                .label(label)
                .on_press(move || bus.send(item.action.clone()))
        });
    view().class(class).fill((
        view().class("crumbs").fill((
            sapid::button()
                .unstyled()
                .class("pane-title")
                .name(if right {
                    "Focus right editor"
                } else {
                    "Focus left editor"
                })
                .label(if right { "2" } else { "1" })
                .on_press(move || focus.send(Action::Cmd(cmd.into()))),
            crumbs,
        )),
        view()
            .class("code")
            .node_ref(code)
            .on(resize, move |_| resize_bus.send(Action::Resize))
            .fill((
                viewport.widget(bus.clone()),
                input()
                    .class("ime")
                    .style(viewport.ime)
                    .name(if right {
                        "Right code input"
                    } else {
                        "Code input"
                    })
                    .node_ref(ime),
                ui.tools.popup(bus),
                viewport.hover.widget(bus),
                viewport.values.widget(bus),
                ui.references[right as usize].widget(bus),
                ui.test_peek[right as usize].widget(bus),
                ui.marker[right as usize].widget(bus),
            )),
    ))
}

fn terminal_editor_tools(bus: &Bus, icons: ProductIcons) -> impl Widget {
    let tool = toolbar(icons);
    view().class("terminal-editor-tools").fill((
        tool(bus, "new", "New Terminal in Editor", "termNewEditor"),
        tool(
            bus,
            "down",
            "New Terminal in Editor With Profile",
            "termProfileEditor",
        ),
        tool(
            bus,
            "search",
            "Find in Terminal Editor (Ctrl+F)",
            "termEditorAction:termFind",
        ),
        tool(
            bus,
            "term-history",
            "Terminal Editor History",
            "termEditorAction:termHistory",
        ),
        tool(
            bus,
            "refresh",
            "Restart Terminal Editor",
            "termEditorAction:restartTerm",
        ),
        tool(
            bus,
            "term-to-panel",
            "Move Terminal into Panel",
            "termEditorAction:termToPanel",
        ),
        tool(
            bus,
            "term-to-window",
            "Move Terminal Editor into New Window",
            "termEditorAction:termToWindow",
        ),
        tool(
            bus,
            "term-side",
            "Split Terminal Editor",
            "termEditorAction:splitTerm",
        ),
    ))
}

fn terminal_notifications(ui: Ui, bus: &Bus) -> impl Widget {
    glory::ui::fragment((
        // Give each BEL a new live node, even for consecutive identical
        // announcements. The accessible name never comes from PTY output.
        each(ui.terminal_announcements).key(Clone::clone).seed(|_| {
            view()
                .class("terminal-announcement")
                .role(glory::render::Role::Alert)
                .name("Terminal Bell")
        }),
        each(
            ui.signature_alert
                .map(|s| s.iter().cloned().collect::<Vec<_>>()),
        )
        .key(Clone::clone)
        .seed(|message| {
            view()
                .class("signature-alert")
                .role(glory::render::Role::Alert)
                .name(message)
        }),
        ui.notices.widget(ui, bus),
    ))
}

fn terminal_overlays(ui: Ui, bus: &Bus) -> impl Widget {
    glory::ui::fragment((
        terminal_menu_ui::widget(ui.tools.menu, bus.clone()),
        terminal_suggest_ui::widget(ui.term_suggest, bus.clone()),
        palette(ui, bus),
    ))
}

pub fn terminal_window(ui: Ui, bus: Bus) -> impl Widget {
    let tool = toolbar(ui.product_icons);
    let tools = ui.tools.in_window();
    view().class("workbench term-editor terminal-window").fill((
        view().class("main").fill((
            tools.editor_groups(
                &bus,
                view().class("strip").fill((
                    view()
                        .class("tabs")
                        .fill(tools.editor_tabs(&bus, ui.active_tab, false)),
                    terminal_editor_tools(&bus, ui.product_icons),
                )),
                ui.active_side_tab,
            ),
            tools.find_layer(&bus),
        )),
        view().class("status").fill((
            sapid::button()
                .unstyled()
                .class("status-link")
                .name("Switch Terminal (Ctrl+P)")
                .label("Terminals  Ctrl+P")
                .on_press({
                    let bus = bus.clone();
                    move || bus.send(Action::Cmd("termQuick".into()))
                }),
            text().class("message").content(ui.status),
            tool(
                &bus,
                "term-new-window",
                "New Terminal in New Window",
                "termNewWindow",
            ),
        )),
        terminal_notifications(ui, &bus),
        terminal_overlays(ui, &bus),
    ))
}

fn activity_bar(ui: Ui, bus: &Bus) -> impl Widget {
    let button = product_buttons(ui.product_icons, true, move |style, command| {
        if ui.layout.with(|s| product::active(s, command)) {
            style.activity
        } else {
            style.inactive
        }
    });
    // Glory buttons accept inline content only. A sibling overlay allows
    // its own background, accessibility label and pointer-transparent hit area.
    let tool = |bus: &Bus, class: &'static str, name: &str, cmd: &'static str| -> Box<dyn Widget> {
        let button = button(bus, class, name, cmd);
        match activity_ui::badge(ui.activity, ui.product_icons, cmd) {
            Some(badge) => Box::new(view().class("activity-slot").fill((button, badge))),
            None => Box::new(button),
        }
    };
    view().class("rail").fill((
        tool(bus, "files", "Explorer (Ctrl+Shift+E)", "explorer"),
        tool(bus, "search", "Search (Ctrl+Shift+F)", "search"),
        tool(bus, "git", "Source Control (Ctrl+Shift+G)", "scm"),
        tool(bus, "debug", "Run and Debug (Ctrl+Shift+D)", "debug"),
        tool(
            bus,
            "extensions",
            "Extensions (Ctrl+Shift+X)",
            "workbench.view.extensions",
        ),
        tool(bus, "testing", "Testing", "testsView"),
        tool(bus, "task", "Run Task", "taskRun"),
        tool(bus, "problems", "Problems (Ctrl+Shift+M)", "problems"),
        tool(bus, "terminal", "Terminal (Ctrl+`)", "terminal"),
        tool(
            bus,
            "term-new-window",
            "New Terminal in New Window",
            "termNewWindow",
        ),
        view().class("spacer"),
        tool(bus, "keyboard", "Keyboard Shortcuts", "commands"),
    ))
}

pub fn workbench(ui: Ui, bus: Bus) -> impl Widget {
    let tool = toolbar(ui.product_icons);
    let quick = bus.clone();
    let layout = ui.layout.map(move |layout| {
        if ui.tools.editor_id.get().is_some() {
            format!("{layout} term-editor")
        } else {
            layout.clone()
        }
    });
    view().class(layout).fill((
        view().class("top").fill((
            view()
                .class("brand")
                .fill((text().class("mark").content("❯"), text().content("Devet"))),
            tool(&bus, "folder", "Open Folder (Ctrl+Shift+O)", "folder"),
            tool(&bus, "open", "Open File (Ctrl+O)", "open"),
            sapid::button()
                .unstyled()
                .class("quick-open")
                .name("Go to File (Ctrl+P)")
                .fill((
                    product::picture(
                        ui.product_icons,
                        "search",
                        16.,
                        |s| s.foreground,
                        || text().class("glyph").content(glyph("search")),
                    ),
                    text().class("quick-label").content(ui.root),
                    text().class("key").content("Ctrl P"),
                ))
                .on_press(move || quick.send(Action::Cmd("quick".into()))),
            view().class("spacer"),
            tool(&bus, "sidebar", "Toggle Sidebar (Ctrl+B)", "sidebar"),
            tool(
                &bus,
                "command",
                "Command Palette (Ctrl+Shift+P)",
                "commands",
            ),
            tool(&bus, "save", "Save (Ctrl+S)", "save"),
        )),
        view().class("body").fill((
            activity_bar(ui, &bus),
            sidebar(ui, &bus),
            view().class("main").fill((
                ui.tools.editor_groups(
                    &bus,
                    glory::ui::fragment((
                        view().class("strip").fill((
                            view().class("tabs").fill((
                                tabs(ui, &bus),
                                ui.tools.editor_tabs(&bus, ui.active_tab, false),
                            )),
                            view().class("text-tools").fill((
                                tool(&bus, "back", "Go Back (Alt+Left)", "back"),
                                tool(&bus, "definition", "Go to Definition (F12)", "definition"),
                                tool(
                                    &bus,
                                    "references",
                                    "Go to References (Shift+F12)",
                                    "editor.action.goToReferences",
                                ),
                                tool(&bus, "rename", "Rename Symbol (F2)", "rename"),
                                tool(&bus, "find", "Find (Ctrl+F)", "find"),
                                tool(&bus, "replace", "Replace (Ctrl+H)", "replace"),
                                tool(&bus, "split", "Split Editor Right", "split"),
                                tool(&bus, "compare", "Compare Left and Right Editors", "compare"),
                                tool(&bus, "join", "Join Editor Groups", "join"),
                            )),
                            terminal_editor_tools(&bus, ui.product_icons),
                            tool(
                                &bus,
                                "terminal",
                                "New Terminal to the Side",
                                "termNewEditorSide",
                            ),
                        )),
                        ui.scm.diff(&bus, ui.product_icons),
                        ui.merge.view(&bus),
                        ui.snapshot.view(&bus),
                        ui.search_editor.widget(&bus, ui.product_icons),
                        find_bar(ui, &bus),
                        view()
                            .class("editors")
                            .fill((pane(ui, &bus, false), pane(ui, &bus, true))),
                        view().class("welcome").fill((
                            text().class("mark").content("❯"),
                            text().class("welcome-name").content("Devet"),
                            start_action(&bus, "New File", "Ctrl N", "new"),
                            start_action(&bus, "Open File", "Ctrl O", "open"),
                            start_action(&bus, "Open Folder", "Ctrl Shift O", "folder"),
                            start_action(&bus, "Command Palette", "Ctrl Shift P", "commands"),
                        )),
                    )),
                    ui.active_side_tab,
                ),
                ui.tools.panel(&bus, ui.debug),
                ui.peek.widget(&bus, ui.tools.panel_kind, ui.product_icons),
                ui.hint_view.widget(&bus, ui.tools.panel_kind),
                ui.tools.find_layer(&bus),
            )),
        )),
        view().class("status").fill((
            sapid::button()
                .unstyled()
                .class(ui.branch.map(|b| {
                    if b.is_empty() {
                        "hidden".to_owned()
                    } else {
                        "branch".to_owned()
                    }
                }))
                .label(ui.branch)
                .name("Switch Git Branch")
                .on_press({
                    let bus = bus.clone();
                    move || bus.send(Action::Cmd("gitBranches".into()))
                }),
            tools_ui::status_button(&bus, "problems", ui.tools.count),
            text().class("message").content(ui.status),
            view().class("spacer"),
            tools_ui::status_button(&bus, "restartLsp", ui.tools.lsp),
            sapid::button()
                .unstyled()
                .class("location")
                .name("Go to Line")
                .label(ui.cursor)
                .on_press({
                    let bus = bus.clone();
                    move || bus.send(Action::Cmd("goto".into()))
                }),
            text().class("format").content(ui.format),
            text().class("lang i-code").content(ui.language),
        )),
        terminal_notifications(ui, &bus),
        ui.processes.widget(&bus),
        gutter_ui::widget(ui.gutter, bus.clone()),
        terminal_overlays(ui, &bus),
    ))
}

fn match_options(ui: Ui, bus: &Bus, workspace: bool) -> impl Widget {
    let options = if workspace {
        ui.search_options
    } else {
        ui.find_options
    };
    let toggle = |label: &'static str, option: &'static str, title: &'static str| {
        let bus = bus.clone();
        let cmd = format!("{}{option}", if workspace { "search" } else { "find" });
        sapid::button()
            .unstyled()
            .name(title)
            .fill(product::symbol(
                ui.product_icons,
                product::option(option),
                label,
            ))
            .class(options.map(move |opt| {
                let active = match option {
                    "Case" => opt.case,
                    "Word" => opt.word,
                    _ => opt.regex,
                };
                if active {
                    "match-opt enabled"
                } else {
                    "match-opt"
                }
                .to_string()
            }))
            .on_press(move || bus.send(Action::Cmd(cmd.clone())))
    };
    let group = view().class("match-options").fill((
        toggle("Aa", "Case", "Match Case"),
        toggle("ab", "Word", "Match Whole Word"),
        toggle(".*", "Regex", "Regular Expression"),
    ));
    if workspace {
        return group;
    }
    let bus = bus.clone();
    group.fill(
        sapid::button()
            .unstyled()
            .name("Find in Selection (Alt+L)")
            .fill(product::symbol(ui.product_icons, "find-selection", "Sel"))
            .pressed(ui.find_in_selection)
            .class(ui.find_in_selection.map(|enabled| {
                (if *enabled {
                    "match-opt find-scope enabled"
                } else {
                    "match-opt find-scope"
                })
                .to_owned()
            }))
            .on_press(move || bus.send(Action::Cmd("toggleFindInSelection".into()))),
    )
}

fn find_bar(ui: Ui, bus: &Bus) -> impl Widget {
    let tool = toolbar(ui.product_icons);
    let send = bus.clone();
    let replace = bus.clone();
    view()
        .class(ui.find_mode.map(|m| format!("find-bar {m}")))
        .fill((
            text().class("find-name").content(ui.find_mode.map(|m| {
                match m.as_str() {
                    "goto" => "Go to line",
                    "replace" => "Replace",
                    _ => "Find",
                }
                .to_string()
            })),
            field(
                ui.find_node,
                ui.needle,
                "Find or go to line",
                bus,
                Focus::Find,
            ),
            view().class("replace-field").fill(field(
                ui.replace_node,
                ui.replacement,
                "Replace with",
                bus,
                Focus::Replace,
            )),
            match_options(ui, bus, false),
            text().class("match-count").content(ui.match_count),
            tool(bus, "prev", "Previous Match", "previousMatch"),
            tool(bus, "next", "Next Match or Go", "match"),
            sapid::button()
                .unstyled()
                .class("replace-all")
                .label("Replace")
                .on_press(move || replace.send(Action::Cmd("replaceOne".into()))),
            sapid::button()
                .unstyled()
                .class("replace-all")
                .label("Replace All")
                .on_press(move || send.send(Action::Cmd("replaceAll".into()))),
            tool(bus, "close", "Dismiss", "dismiss"),
        ))
}

fn start_action(
    bus: &Bus,
    label: &'static str,
    key: &'static str,
    cmd: &'static str,
) -> impl Widget {
    let bus = bus.clone();
    sapid::button()
        .unstyled()
        .class("start")
        .name(label)
        .fill((text().content(label), text().class("key").content(key)))
        .on_press(move || bus.send(Action::Cmd(cmd.into())))
}
