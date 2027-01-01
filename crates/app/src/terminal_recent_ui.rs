//! Cross-session command and directory picks. Only the controller owns
//! the full editable command. A list item never submits its display label.
use super::*;
use crate::app::{RecentInfo, RecentOp, TerminalCopy};
use devet_storage::recent::{Entry, Kind};

fn matches_query(value: &str, query: &str, fuzzy: bool) -> bool {
    if query.is_empty() {
        return true;
    }
    let haystack = value.to_lowercase();
    if !fuzzy {
        return haystack.contains(query);
    }
    let mut chars = haystack.chars();
    query.chars().all(|c| chars.any(|next| next == c))
}

fn preview(value: &str) -> String {
    // Keep the tail visible for paths with a long common prefix. Filtering
    // always uses the complete text, including anything elided here.
    let single;
    let value = if value.contains(['\r', '\n', '\t']) {
        single = value
            .replace("\r\n", "\n")
            .replace(['\r', '\n'], r" \n ")
            .replace('\t', " ");
        single.as_str()
    } else {
        value
    };
    if value.chars().nth(180).is_none() {
        return value.to_owned();
    }
    let mut label: String = value.chars().take(128).collect();
    label.push('…');
    if let Some((tail, _)) = value.char_indices().rev().nth(50) {
        label.push_str(&value[tail..]);
    }
    label
}

pub(crate) fn recent_rows(
    entries: &[Entry],
    info: &[RecentInfo],
    session: u64,
    query: &str,
    fuzzy: bool,
    token: u64,
) -> Vec<Item> {
    let query = query.trim().to_lowercase();
    let mut rows = Vec::new();
    for (index, entry) in entries.iter().enumerate() {
        if !matches_query(&entry.value, &query, fuzzy) {
            continue;
        }
        let info = info.get(index).copied().unwrap_or_default();
        let origin = match entry.session {
            Some(id) if id == session => "Current session",
            Some(_) => "Other session",
            None => "Previous session",
        };
        let multiline = entry.value.contains(['\r', '\n']);
        let (icon, mut detail) = if info.file {
            (
                if multiline {
                    "term-multiline"
                } else {
                    "term-source"
                },
                "Shell history file".to_owned(),
            )
        } else if entry.pinned {
            ("term-pin", format!("Pinned · {origin}"))
        } else if entry.kind == Kind::Directory {
            ("folder", origin.to_owned())
        } else {
            ("term-history", origin.to_owned())
        };
        if multiline {
            detail.push_str(" · Multiline · Preview");
        }
        if !info.file {
            if let Some(exit) = info.exit {
                detail.push_str(&format!(" · Exit {exit}"));
            }
            if info.output {
                detail.push_str(" · Ctrl+Enter Output");
            }
        }
        rows.push(Item {
            label: preview(&entry.value),
            detail,
            icon: icon.into(),
            action: Action::TermRecent(token, index, RecentOp::Edit),
            active: false,
            depth: 0,
        });
    }
    if rows.is_empty() {
        let (label, detail) = if entries.is_empty() {
            ("No recent entries", "No records in this workspace")
        } else if fuzzy {
            ("No matches", "Try a shorter query")
        } else {
            ("No matches", "Ctrl+F for fuzzy search")
        };
        rows.push(Item {
            label: label.into(),
            detail: detail.into(),
            icon: "info".into(),
            action: Action::TerminalHistoryNotice,
            active: false,
            depth: 0,
        });
    }
    rows
}

fn action_row(
    token: u64,
    index: usize,
    op: RecentOp,
    label: &str,
    detail: &str,
    icon: &str,
) -> Item {
    Item {
        label: label.into(),
        detail: detail.into(),
        icon: icon.into(),
        action: Action::TermRecent(token, index, op),
        active: false,
        depth: 0,
    }
}

pub(crate) fn recent_edit_rows(
    entry: &Entry,
    info: RecentInfo,
    index: usize,
    token: u64,
) -> Vec<Item> {
    let remove = match entry.kind {
        Kind::Directory => "Forget original directory",
        Kind::Command => "Forget original command",
    };
    let pin = if entry.pinned {
        (
            RecentOp::Pin,
            "Unpin",
            "Remove from pinned entries",
            "term-unpin",
        )
    } else {
        (RecentOp::Pin, "Pin", "Keep at the top", "term-pin")
    };
    let mut actions = vec![
        (RecentOp::Run, "Run", "Execute edited command", "terminal"),
        (
            RecentOp::Insert,
            "Insert",
            "Insert without running",
            "term-paste",
        ),
    ];
    if !info.file {
        if info.output {
            actions.push((
                RecentOp::Output,
                "View Output",
                "Original command",
                "term-history",
            ));
        }
        actions.push(pin);
        actions.push((RecentOp::Remove, "Remove", remove, "trash"));
    }
    actions.push((RecentOp::Back, "Back", "Esc", "back"));
    actions
        .into_iter()
        .map(|(op, label, detail, icon)| action_row(token, index, op, label, detail, icon))
        .collect()
}

pub(crate) fn recent_page_rows(
    mode: &str,
    token: u64,
    index: usize,
    has_output: bool,
) -> Vec<Item> {
    let mut rows = vec![
        action_row(token, index, RecentOp::Back, "Back", "Esc", "back"),
        action_row(
            token,
            index,
            RecentOp::Open,
            "Open in Editor",
            "Read only",
            "open",
        ),
    ];
    match mode {
        "termRecentSource" => {
            rows.push(action_row(
                token,
                index,
                RecentOp::Reload,
                "Reload",
                "Shell history file",
                "refresh",
            ));
        }
        "termRecentOutput" | "termRecentMultiline" => {
            let with_output = mode == "termRecentOutput" && has_output;
            rows.push(action_row(
                token,
                index,
                RecentOp::Copy(TerminalCopy::Command),
                "Copy Command",
                "Plain text",
                "term-copy",
            ));
            if mode == "termRecentMultiline" {
                // Back stays first so pressing Enter twice never executes a file entry.
                for (op, label, detail, icon) in [
                    (RecentOp::EditCopy, "Edit Copy", "New editor tab", "open"),
                    (
                        RecentOp::Insert,
                        "Insert",
                        "Bracketed paste only",
                        "term-paste",
                    ),
                    (
                        RecentOp::Run,
                        "Run All Lines",
                        "Execute in terminal",
                        "terminal",
                    ),
                ] {
                    rows.push(action_row(token, index, op, label, detail, icon));
                }
            }
            if with_output {
                for (kind, label, detail) in [
                    (
                        TerminalCopy::CommandAndOutput,
                        "Copy Command and Output",
                        "Plain text",
                    ),
                    (TerminalCopy::Output, "Copy Output", "Plain text"),
                    (
                        TerminalCopy::OutputAsHtml,
                        "Copy Output as HTML",
                        "Formatted",
                    ),
                ] {
                    rows.push(action_row(
                        token,
                        index,
                        RecentOp::Copy(kind),
                        label,
                        detail,
                        "term-copy",
                    ));
                }
            }
        }
        _ => return Vec::new(),
    }
    rows
}

pub(super) fn list_title(ui: Ui, commands: bool) -> String {
    let title = if commands {
        "Run Recent Command"
    } else {
        "Go to Recent Directory"
    };
    let search = if ui.recent_fuzzy.get() {
        "Fuzzy on"
    } else {
        "Fuzzy off"
    };
    let shortcuts =
        ui.choices.with(
            |rows| match rows.iter().find(|r| r.active).map(|r| r.icon.as_str()) {
                Some("term-source") => "Enter Edit",
                Some("term-multiline") => "Enter Preview",
                Some("info") | None => "",
                _ => "Enter Edit   ·   Ctrl+P Pin / Unpin   ·   Shift+Delete Remove",
            },
        );
    let mut header = format!("{title}   ·   Ctrl+F {search}");
    let file = ui.recent_file.get();
    if commands && !file.is_empty() {
        if file != "Choose File…" {
            header.push_str("   ·   Ctrl+H History");
        }
        header.push_str("   ·   Ctrl+Shift+H Choose File");
    }
    if !shortcuts.is_empty() {
        header.push_str("   ·   ");
        header.push_str(shortcuts);
    }
    if commands && !file.is_empty() && !ui.recent_path.with(String::is_empty) {
        let path = ui.recent_path.get();
        header.push_str("\nSource   ·   ");
        let count = path.chars().count();
        if count > 68 {
            header.extend(path.chars().take(12));
            header.push('…');
            header.extend(path.chars().skip(count - 55));
        } else {
            header.push_str(&path);
        }
    }
    header
}

pub(super) fn source_button(ui: Ui, bus: &Bus) -> impl Widget {
    let bus = bus.clone();
    each(ui.palette.map(move |mode| {
        if mode == "termRecentCommand" {
            let label = ui.recent_file.get();
            if !label.is_empty() {
                return vec![(ui.recent_token.get(), label)];
            }
        }
        Vec::new()
    }))
    .key(Clone::clone)
    .seed(move |(token, label)| {
        let choose = bus.clone();
        let mut controls = view().class("recent-files");
        let single = label == "Choose File…";
        if !single {
            let open = bus.clone();
            controls = controls.fill(
                sapid::button()
                    .unstyled()
                    .class("recent-source")
                    .enabled(label != "Loading…")
                    .name(label.clone())
                    .label(label)
                    .on_press(move || {
                        open.send(Action::TermRecent(token, usize::MAX, RecentOp::ShellFile))
                    }),
            );
        }
        controls.fill(
            sapid::button()
                .unstyled()
                .class(if single {
                    "recent-source"
                } else {
                    "recent-source recent-browse"
                })
                .name("Choose shell history file (Ctrl+Shift+H)")
                .fill(
                    text()
                        .class(if single { "recent-choose" } else { "glyph" })
                        .content(if single {
                            "Choose File…"
                        } else {
                            glyph("folder")
                        }),
                )
                .on_press(move || {
                    choose.send(Action::TermRecent(token, usize::MAX, RecentOp::ChooseFile))
                }),
        )
    })
}

pub(super) fn fuzzy_button(ui: Ui, bus: &Bus) -> impl Widget {
    let bus = bus.clone();
    each(ui.palette.map(move |mode| {
        matches!(mode.as_str(), "termRecentCommand" | "termRecentDirectory")
            .then(|| ui.recent_token.get())
            .into_iter()
            .collect::<Vec<_>>()
    }))
    .key(Clone::clone)
    .seed(move |token| {
        let bus = bus.clone();
        sapid::button()
            .unstyled()
            .class(ui.recent_fuzzy.map(|on| {
                if *on {
                    "recent-fuzzy enabled"
                } else {
                    "recent-fuzzy"
                }
                .to_owned()
            }))
            .pressed(ui.recent_fuzzy)
            .name("Toggle fuzzy search (Ctrl+F)")
            .label("Fuzzy")
            .on_press(move || bus.send(Action::TermRecent(token, usize::MAX, RecentOp::Fuzzy)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::apace::shell::WindowApp;
    use glory::render::{Query, QueryValue, Rect};

    fn entry(value: &str, session: Option<u64>, pinned: bool) -> Entry {
        Entry {
            value: value.to_owned(),
            kind: Kind::Command,
            shell: "pwsh".into(),
            session,
            pinned,
        }
    }

    #[test]
    fn filtering_uses_the_full_unicode_value_without_renumbering_or_executing_it() {
        let entries = [
            entry("git status", Some(1), true),
            entry("Cargo test 目录甲 乙", Some(2), false),
            entry("echo Ωμέγα", None, false),
        ];
        let rows = recent_rows(&entries, &[], 1, "", false, 90);
        assert_eq!(rows[0].icon, "term-pin");
        assert_eq!(rows[0].detail, "Pinned · Current session");
        assert_eq!(rows[1].detail, "Other session");
        assert_eq!(rows[2].detail, "Previous session");
        let find = |query: &str, fuzzy| recent_rows(&entries, &[], 1, query, fuzzy, 91);
        assert!(matches!(
            find("ΩΜΈΓΑ", false)[0].action,
            Action::TermRecent(91, 2, RecentOp::Edit)
        ));
        assert!(matches!(
            find("Ct目乙", false)[0].action,
            Action::TerminalHistoryNotice
        ));
        let matched = find("Ct目乙", true);
        assert_eq!(matched.len(), 1);
        assert_eq!(matched[0].label, entries[1].value);
        assert!(matches!(
            matched[0].action,
            Action::TermRecent(91, 1, RecentOp::Edit)
        ));
        assert!(matches!(
            recent_rows(&[], &[], 1, "", true, 93)[0].action,
            Action::TerminalHistoryNotice
        ));
    }

    #[test]
    fn single_line_display_shortens_long_paths_but_searches_the_middle() {
        let mut directory = entry(
            &format!("/头/{}/needle/{}/尾", "目录".repeat(120), "界".repeat(200)),
            Some(4),
            false,
        );
        directory.kind = Kind::Directory;
        let rows = recent_rows(&[directory], &[], 4, "needle", false, 9);
        assert_eq!(rows[0].icon, "folder");
        assert!(rows[0].label.chars().count() <= 180);
        assert!(rows[0].label.starts_with("/头/") && rows[0].label.ends_with("/尾"));
        assert!(rows[0].label.contains('…'));
        assert_eq!(preview("echo a\r\necho\tb"), r"echo a \n echo b");
    }

    #[test]
    fn edit_actions_keep_the_original_index_and_the_edit_generation() {
        for pinned in [true, false] {
            let rows = recent_edit_rows(
                &entry("test", Some(7), pinned),
                RecentInfo::default(),
                43,
                96,
            );
            assert_eq!(rows[2].label, if pinned { "Unpin" } else { "Pin" });
            let ops = [
                RecentOp::Run,
                RecentOp::Insert,
                RecentOp::Pin,
                RecentOp::Remove,
                RecentOp::Back,
            ];
            assert_eq!(rows.len(), ops.len());
            for (row, op) in rows.iter().zip(ops) {
                assert!(row.action == Action::TermRecent(96, 43, op));
            }
        }
    }

    #[test]
    fn output_and_file_metadata_follow_the_original_indices() {
        let entries = [
            entry("other", Some(3), false),
            entry("echo status", Some(42), true),
            entry("echo 一\necho 二", None, false),
        ];
        let info = [
            RecentInfo::default(),
            RecentInfo {
                output: true,
                exit: Some(17),
                ..Default::default()
            },
            RecentInfo {
                file: true,
                ..Default::default()
            },
        ];
        let rows = recent_rows(&entries, &info, 42, "echo", false, 4);
        assert_eq!(rows.len(), 2);
        for field in ["Pinned", "Current session", "Exit 17", "Ctrl+Enter Output"] {
            assert!(rows[0].detail.contains(field));
        }
        assert_eq!(rows[1].label, r"echo 一 \n echo 二");
        assert!(rows[1].detail.contains("Shell history file"));
        assert!(rows[1].detail.contains("Preview"));
        assert!(matches!(
            rows[1].action,
            Action::TermRecent(4, 2, RecentOp::Edit)
        ));
        let output = recent_edit_rows(&entries[1], info[1], 1, 5);
        assert_eq!(output[2].label, "View Output");
        assert!(matches!(
            output[2].action,
            Action::TermRecent(5, 1, RecentOp::Output)
        ));
        // Even a stale pin or an unexpected output field cannot introduce
        // commands that change history in the source-file action list.
        let file = recent_edit_rows(
            &entry("echo 一", None, true),
            RecentInfo {
                file: true,
                ..info[1]
            },
            2,
            6,
        );
        assert_eq!(file.len(), 3);
        for (row, op) in file
            .iter()
            .zip([RecentOp::Run, RecentOp::Insert, RecentOp::Back])
        {
            assert!(row.action == Action::TermRecent(6, 2, op));
        }
    }

    #[test]
    fn only_reviewed_multiline_commands_offer_execution_and_never_by_default() {
        use RecentOp::{Back, Copy, EditCopy, Insert, Open, Reload, Run};
        use TerminalCopy::{Command, CommandAndOutput, Output, OutputAsHtml};
        for (mode, has_output, ops) in [
            ("termRecentSource", true, vec![Back, Open, Reload]),
            (
                "termRecentMultiline",
                false,
                vec![Back, Open, Copy(Command), EditCopy, Insert, Run],
            ),
            ("termRecentOutput", false, vec![Back, Open, Copy(Command)]),
            (
                "termRecentOutput",
                true,
                vec![
                    Back,
                    Open,
                    Copy(Command),
                    Copy(CommandAndOutput),
                    Copy(Output),
                    Copy(OutputAsHtml),
                ],
            ),
        ] {
            let rows = recent_page_rows(mode, 82, 123, has_output);
            assert_eq!(rows.len(), ops.len());
            for (row, op) in rows.iter().zip(ops) {
                assert!(row.action == Action::TermRecent(82, 123, op));
            }
        }
        assert!(recent_page_rows("termRecentEdit", 82, 123, false).is_empty());
    }

    fn bounds(app: &glory::App, name: &str) -> Rect {
        let id = {
            let tree = app.tree();
            let mut stack = tree.roots().to_vec();
            loop {
                let id = stack.pop().unwrap_or_else(|| panic!("missing {name}"));
                let node = tree.node(id).unwrap();
                if node.descriptor.view().name.as_deref() == Some(name) {
                    break id;
                }
                stack.extend_from_slice(&node.children);
            }
        };
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(id), move |r| {
                if let Ok(QueryValue::Bounds(rect)) = r {
                    tx.send(rect).unwrap();
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    }

    #[test]
    fn narrow_picker_keeps_history_controls_and_output_actions_in_reach() {
        let win = WindowApp::new();
        win.renderer().set_viewport(390, 520, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css")
        ));
        let app = win.app();
        let ui = Ui::new(app.scope());
        let cmd = entry("cargo test --workspace", Some(4), true);
        set(ui.recent_token, 8);
        set(ui.recent_file, "Load History".into());
        set(
            ui.recent_path,
            format!("/mnt/home/{}/历史.txt", "项目目录/".repeat(120)),
        );
        set(ui.palette, "termRecentCommand".to_owned());
        let info = RecentInfo {
            output: true,
            exit: Some(0),
            ..Default::default()
        };
        set(
            ui.choices,
            recent_rows(std::slice::from_ref(&cmd), &[info], 4, "", false, 8),
        );
        win.mount(
            view()
                .class("workbench")
                .fill(palette(ui, &Bus::for_ui_tests())),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let input = bounds(app, "Filter recent commands…");
        let fuzzy = bounds(app, "Toggle fuzzy search (Ctrl+F)");
        let header = list_title(ui, true);
        assert!(header.contains("Ctrl+Shift+H") && header.ends_with("/历史.txt"));
        assert!(header.contains('…') && header.chars().count() < 300);
        assert!(!list_title(ui, false).contains("历史.txt"));
        assert!(input.width > 80. && fuzzy.x >= input.x + input.width - 1.);
        assert!(fuzzy.width > 26. && fuzzy.x + fuzzy.width <= 391.);
        assert!((bounds(app, &cmd.value).height - 32.).abs() <= 1.);
        for label in ["Load History", "Loading…", "View Source"] {
            set(ui.recent_file, label.into());
            settle();
            let input = bounds(app, "Filter recent commands…");
            let source = bounds(app, label);
            let choose = bounds(app, "Choose shell history file (Ctrl+Shift+H)");
            assert!(
                source.width > 40.
                    && source.x >= input.x + input.width - 1.
                    && choose.width >= 20.
                    && choose.x >= source.x + source.width - 1.
                    && choose.x + choose.width <= 391.,
                "{source:?} {choose:?}"
            );
        }
        set(ui.recent_file, "Choose File…".into());
        set(ui.recent_path, String::new());
        settle();
        assert!(bounds(app, "Choose shell history file (Ctrl+Shift+H)").width > 40.);
        assert!(!list_title(ui, true).contains("Ctrl+H History"));
        set(ui.recent_file, String::new());
        settle();
        assert!(bounds(app, "Filter recent commands…").width > input.width);
        assert!(!list_title(ui, true).contains("Ctrl+Shift+H"));
        set(ui.recent_fuzzy, true);
        set(ui.palette, "termRecentDirectory".into());
        settle();
        assert!(bounds(app, "Filter recent directories…").width > input.width);
        set(ui.palette, "termRecentEdit".into());
        set(ui.filter, cmd.value.clone());
        set(ui.review, cmd.value.repeat(40));
        set(ui.choices, recent_edit_rows(&cmd, info, 0, 9));
        settle();
        let edited = bounds(app, "Edit command before running…");
        assert!(edited.width > input.width);
        assert_eq!(ui.filter.get_untracked(), cmd.value);
        let mut bottom = edited.y + edited.height;
        for label in ["Run", "Insert", "View Output", "Unpin", "Remove", "Back"] {
            let r = bounds(app, label);
            assert!(
                r.x >= 0.
                    && r.x + r.width <= 391.
                    && r.y >= bottom - 1.
                    && (r.height - 32.).abs() <= 1.,
                "{label} {r:?}"
            );
            bottom = r.y + r.height;
        }
        assert!(bottom <= 521.);
        for (mode, last) in [
            ("termRecentSource", "Reload"),
            ("termRecentMultiline", "Run All Lines"),
            ("termRecentOutput", "Copy Output as HTML"),
        ] {
            set(ui.palette, mode.into());
            set(ui.review, "模拟输出\n".repeat(250));
            set(ui.choices, recent_page_rows(mode, 10, 0, true));
            settle();
            let back = bounds(app, "Back");
            let open = bounds(app, "Open in Editor");
            let end = bounds(app, last);
            assert!(open.y >= back.y + back.height - 1. && end.y >= open.y + open.height - 1.);
            assert!(
                end.y + end.height <= 521. && end.x + end.width <= 391.,
                "{end:?}"
            );
        }
    }
}
