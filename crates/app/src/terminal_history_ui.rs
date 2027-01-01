//! Rows for the current terminal's recent commands.
use super::*;
use crate::app::TerminalCopy;
use crate::terminal::history::Entry;

// Show line breaks and indentation without turning one history entry into
// several picker rows. The output viewer retains the original command.
fn label(command: &str) -> String {
    static SPACE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\s{3,}").unwrap());
    let line = command
        .replace("\r\n", "\n")
        .replace(['\r', '\n'], "⏎")
        .replace('\t', " ");
    SPACE.replace_all(&line, "⋯").into_owned()
}

pub(crate) fn terminal_history_rows(entries: &[Entry], query: &str, token: u64) -> Vec<Item> {
    let query = query.trim().to_lowercase();
    // "exit:1" and "exit 1" should not also return "Exit 127".
    let exit_filter = query
        .strip_prefix("exit:")
        .or_else(|| query.strip_prefix("exit "))
        .and_then(|number| number.trim().parse::<i32>().ok());
    let mut rows = Vec::new();
    // The buffer already emits newest first. Never renumber filtered rows.
    for (index, e) in entries.iter().enumerate() {
        let (state, icon, alias) = match (e.running, e.exit) {
            (true, _) => ("Running".to_owned(), "task", "running"),
            (_, Some(0)) => ("Exit 0".into(), "ref-on", "success"),
            (_, Some(code)) => (format!("Exit {code}"), "error", "failed"),
            (_, None) => ("Unknown exit".into(), "term-history", "unknown"),
        };
        let output = if e.output.is_some() {
            "Output"
        } else {
            "No output"
        };
        if let Some(code) = exit_filter {
            if e.running || e.exit != Some(code) {
                continue;
            }
        } else if !query.is_empty() {
            let command = e.command.to_lowercase();
            let state = state.to_lowercase();
            if !query.split_whitespace().all(|word| {
                command.contains(word)
                    || state.contains(word)
                    || word == alias
                    || (word == "output" && e.output.is_some())
                    || (word == "no-output" && e.output.is_none())
            }) {
                continue;
            }
        }
        rows.push(Item {
            label: label(&e.command),
            detail: format!("{state} · {output}"),
            icon: icon.into(),
            action: Action::TerminalHistory(token, index),
            depth: 0,
            active: false,
        });
    }
    if rows.is_empty() {
        let (label, detail) = if entries.is_empty() {
            ("No recent commands", "Requires shell integration")
        } else {
            ("No matching commands", "Try a command or exit:1")
        };
        rows.push(Item {
            label: label.into(),
            detail: detail.into(),
            icon: "info".into(),
            action: Action::TerminalHistoryNotice,
            depth: 0,
            active: false,
        });
    }
    rows
}

pub(crate) fn terminal_output_rows(token: u64, index: usize, has_output: bool) -> Vec<Item> {
    let mut rows = vec![Item {
        label: "Back to Command History".into(),
        detail: "Esc".into(),
        icon: "back".into(),
        action: Action::TerminalHistoryBack(token),
        active: true,
        depth: 0,
    }];
    for (kind, label) in [
        (TerminalCopy::Command, "Copy Command"),
        (TerminalCopy::CommandAndOutput, "Copy Command and Output"),
        (TerminalCopy::Output, "Copy Output"),
        (TerminalCopy::OutputAsHtml, "Copy Output as HTML"),
    ] {
        if !has_output && kind != TerminalCopy::Command {
            continue;
        }
        rows.push(Item {
            label: label.into(),
            detail: if kind == TerminalCopy::OutputAsHtml {
                "Formatted"
            } else {
                "Plain text"
            }
            .into(),
            icon: "term-copy".into(),
            action: Action::TerminalHistoryCopy(token, index, kind),
            active: false,
            depth: 0,
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::Hit;
    use glory::apace::shell::WindowApp;
    use glory::render::{Query, QueryValue, Rect};

    fn commands() -> [Entry; 4] {
        [
            Entry {
                row: 29,
                command: "cargo build".into(),
                exit: None,
                running: true,
                output: None,
            },
            Entry {
                row: 19,
                command: "cargo Test".into(),
                exit: Some(0),
                running: false,
                output: Some(Hit {
                    start: (20, 0),
                    end: (21, 4),
                }),
            },
            Entry {
                row: 12,
                command: "echo 模块\r\n    cargo check".into(),
                exit: Some(1),
                running: false,
                output: None,
            },
            Entry {
                row: 4,
                command: "missing".into(),
                exit: Some(127),
                running: false,
                output: None,
            },
        ]
    }
    #[test]
    fn rows_filter_without_reassigning_snapshot_indices() {
        let data = commands();
        let rows = terminal_history_rows(&data, "cargo", 41);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].label, "cargo build");
        assert_eq!(rows[0].detail, "Running · No output");
        assert_eq!(rows[1].detail, "Exit 0 · Output");
        assert_eq!(rows[2].label, "echo 模块⏎⋯cargo check");
        assert!(rows.iter().all(|row| !row.active));
        for (query, index) in [
            ("RuNNing", 0),
            ("CARGO teST", 1),
            ("exit 0", 1),
            ("OUTPUT", 1),
            ("模块 FAILED", 2),
            ("exit:1", 2),
            ("Exit 127", 3),
        ] {
            let filtered = terminal_history_rows(&data, query, 42);
            assert_eq!(filtered.len(), 1, "{query}");
            assert!(
                matches!(filtered[0].action,Action::TerminalHistory(42,n) if n==index),
                "{query}"
            );
        }
        for rows in [
            terminal_history_rows(&[], "", 41),
            terminal_history_rows(&data, "not there", 42),
        ] {
            assert!(matches!(rows[0].action, Action::TerminalHistoryNotice));
        }
    }

    fn bounds(app: &glory::App, id: NodeId) -> Rect {
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(id), move |result| {
                if let Ok(QueryValue::Bounds(r)) = result {
                    let _ = tx.send(r);
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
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
    fn window() -> WindowApp {
        let win = WindowApp::new();
        win.renderer().set_viewport(390, 520, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css"),
            "\n",
            include_str!("../ui/terminal_find.css"),
            "\n",
            include_str!("../ui/problems.css"),
            "\n",
            include_str!("../ui/jobs.css"),
            include_str!("../ui/test_results.css"),
            "\n",
            include_str!("../ui/console.css")
        ));
        win
    }

    #[test]
    fn history_and_read_only_output_share_a_narrow_picker() {
        let win = window();
        let app = win.app();
        let ui = Ui::new(app.scope());
        set(ui.palette, "termHistory".into());
        set(ui.choices, terminal_history_rows(&commands(), "", 4));
        win.mount(
            view()
                .class("workbench")
                .fill(palette(ui, &Bus::for_ui_tests())),
        )
        .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let row = bounds(app, named(app, "cargo Test"));
        let prompt = bounds(app, ui.picker_node.get_untracked().unwrap());
        assert!(
            (row.height - 32.).abs() <= 1. && row.x >= 0. && row.x + row.width <= 391.,
            "{row:?}"
        );
        assert!(prompt.height > 10. && prompt.y < row.y, "{prompt:?}");
        set(ui.palette, "termHistoryOutput".into());
        set(ui.review, format!("$ cargo Test\n{}", "ok\n".repeat(160)));
        set(ui.choices, terminal_output_rows(4, 1, true));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let body = bounds(app, ui.review_node.get_untracked().unwrap());
        let back = bounds(app, named(app, "Back to Command History"));
        assert!(
            body.height > 100. && body.y + body.height <= back.y + 1.,
            "{body:?} {back:?}"
        );
        assert!(
            back.y + back.height <= 520. && back.height > 28.,
            "{back:?}"
        );
        let choices = bounds(app, ui.choices_node.get_untracked().unwrap());
        let mut end = back.y + back.height;
        for label in [
            "Copy Command",
            "Copy Command and Output",
            "Copy Output",
            "Copy Output as HTML",
        ] {
            let r = bounds(app, named(app, label));
            assert!(
                r.x >= 0.
                    && r.x + r.width <= 391.
                    && r.y >= end - 1.
                    && (r.height - 32.).abs() <= 1.,
                "{label} {r:?}"
            );
            end = r.y + r.height;
        }
        assert!(
            end <= choices.y + choices.height + 1. && end <= 521.,
            "{choices:?} {end}"
        );
        set(ui.choices, terminal_output_rows(4, 2, false));
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        assert_eq!(ui.choices.with_untracked(Vec::len), 2);
        assert!(matches!(
            ui.choices.get_untracked()[1].action,
            Action::TerminalHistoryCopy(4, 2, TerminalCopy::Command)
        ));
        assert!(bounds(app, ui.review_node.get_untracked().unwrap()).height > body.height);
    }

    #[test]
    fn history_button_and_neighbors_fit_a_narrow_multi_session_panel() {
        let win = window();
        let app = win.app();
        let ui = Ui::new(app.scope());
        set(ui.tools.panel_kind, "terminal".into());
        set(ui.tools.title, "long session name ".repeat(20));
        let rows = terminal_history_rows(&commands(), "", 9);
        set(ui.tools.title_tab, Some((1, Default::default())));
        set(
            ui.tools.tab_styles,
            (1..=rows.len() as u64)
                .map(|id| (id, Default::default()))
                .collect(),
        );
        set(ui.tools.sessions, rows);
        win.mount(
            view()
                .class("workbench")
                .fill(ui.tools.panel(&Bus::for_ui_tests(), ui.debug)),
        )
        .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let mut end = 0.;
        for name in [
            "Find in Terminal (Ctrl+F)",
            "Select All in Terminal (Ctrl+Shift+L)",
            "Command History (Ctrl+Shift+R)",
            "Split Terminal (Ctrl+Shift+5)",
            "Kill Terminal",
            "Hide Panel",
        ] {
            let r = bounds(app, named(app, name));
            assert!(
                r.x >= end - 1. && r.x + r.width <= 391. && r.width >= 20. && r.height >= 20.,
                "{name} {r:?}"
            );
            end = r.x + r.width;
        }
    }
}
