#![cfg(windows)]

use super::*;
use std::fs;

fn ignore_commands(app: &mut App, ignored: &[&str]) {
    let directory = app.root.join(".vscode");
    fs::create_dir_all(&directory).unwrap();
    let settings = serde_json::json!({
        "terminal.integrated.stickyScroll.ignoredCommands": ignored,
    });
    fs::write(directory.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
}

mod conpty {
    use super::*;
    use crate::terminal::{Frame, links::View, mouse::Button, sticky_scroll::StickyScroll};
    use history_tests::{run, split, wait};

    fn scroll(app: &mut App, side: usize, offset: usize) -> Frame {
        let term = app.bottom.at(side).unwrap();
        term.scroll(offset as isize - term.mouse_state().offset as isize);
        wait(app, side, "scrollback offset", |f| f.scrollback == offset)
    }

    fn draft(frame: &Frame) -> Option<String> {
        frame
            .lines
            .iter()
            .map(|line| {
                line.iter()
                    .map(|span| span.text.as_str())
                    .collect::<String>()
            })
            .find(|line| line.contains("UNSUBMITTED'"))
    }

    fn overlay(app: &App, side: usize, frame: &Frame, command: &str) -> StickyScroll {
        let pane = app.ui.tools.panes[side];
        let (session, sticky) = pane.sticky().expect("command above the visible output");
        assert_eq!(Some(session), app.bottom.session_id(side));
        assert_eq!(sticky.view, View::from(frame));
        assert!(sticky.reveal.0 <= sticky.reveal.1 && sticky.reveal.1 < frame.top);
        // Blank cells between differently styled PowerShell tokens may be
        // represented only by the next span's starting column.
        let text: String = sticky
            .lines
            .iter()
            .flatten()
            .map(|span| span.text.as_str())
            .collect();
        assert!(
            text.replace(' ', "").contains(&command.replace(' ', "")),
            "{text:?}"
        );
        let bounds = app.bottom.bounds[side];
        let edge = bounds.y + 6. + app.bottom.metrics.rh * sticky.lines.len() as f64;
        assert!(pane.sticky_at(bounds, (bounds.x + 40., edge - 1.)));
        assert!(!pane.sticky_at(bounds, (bounds.x + 40., edge + 1.)));
        sticky
    }

    #[test]
    #[ignore = "starts two integrated PowerShell sessions and resizes one ConPTY"]
    fn split_sticky_commands_reveal_only_their_own_prompt_and_reject_stale_presses() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["left.txt", "right.txt"] {
            fs::write(dir.path().join(file), format!("{file} output\n").repeat(80)).unwrap();
        }
        let win = WindowApp::new();
        let mut app = split(&win, dir.path());
        let left = run(&mut app, 0, "Get-Content left.txt");
        let right = run(&mut app, 1, "Get-Content right.txt");
        // Leave a real PSReadLine draft on the right, without sending Enter.
        app.bottom
            .at(1)
            .unwrap()
            .write(b"Write-Output 'UNSUBMITTED'")
            .unwrap();
        let before = wait(&mut app, 1, "unsubmitted command", |f| draft(f).is_some());
        let left_frame = scroll(&mut app, 0, 16);
        let right_frame = scroll(&mut app, 1, 24);
        let a = overlay(&app, 0, &left_frame, &left.command);
        let b = overlay(&app, 1, &right_frame, &right.command);
        assert!(a.reveal.0 >= left.row && b.reveal.0 >= right.row);
        let [first, second, ..] = app.ui.tools.panes;
        ignore_commands(&mut app, &["GET-CONTENT RIGHT.TXT"]);
        assert!(first.sticky().is_some() && second.sticky().is_none());
        ignore_commands(&mut app, &[]);
        assert_eq!(second.sticky().unwrap().1, b);

        let bounds = app.bottom.bounds[0];
        let p = (bounds.x + 40., bounds.y + 6. + app.bottom.metrics.rh / 2.);
        let mods = Modifiers::default();
        let press = |app: &mut App, button| app.term_mouse_down(0, p, button, mods).unwrap();

        // Even if the worker has not painted the new offset, a left press on
        // the old overlay must be consumed without following the old target.
        app.bottom.at(0).unwrap().scroll(2);
        let stale = press(&mut app, Button::Left);
        app.term_mouse_up(stale, p, mods);
        assert_eq!(app.bottom.at(0).unwrap().mouse_state().offset, 18);
        let moved = wait(&mut app, 0, "viewport after stale press", |f| {
            f.scrollback == 18
        });
        let current = overlay(&app, 0, &moved, &left.command);
        let left_click = press(&mut app, Button::Left);
        wait(&mut app, 0, "original prompt", |f| {
            f.top == current.reveal.0
        });
        app.term_mouse_up(left_click, p, mods);
        assert_eq!(app.bottom.side(), 0);
        assert!(first.sticky().is_none());
        assert!(!app.bottom.has_selection());
        assert_eq!(second.sticky().unwrap().1, b);

        scroll(&mut app, 0, 16);
        let stale = press(&mut app, Button::Right);
        scroll(&mut app, 0, 20);
        app.term_mouse_up(stale, p, mods);
        assert!(app.ui.tools.menu.get_untracked().is_none());
        let stale = press(&mut app, Button::Right);
        app.cmd("rightTerm").unwrap();
        app.term_mouse_up(stale, p, mods);
        assert_eq!(app.bottom.side(), 1);
        assert!(app.ui.tools.menu.get_untracked().is_none());
        let outside = press(&mut app, Button::Right);
        app.term_mouse_up(outside, (p.0, bounds.y + bounds.height - 10.), mods);
        assert!(app.ui.tools.menu.get_untracked().is_none());

        let click = press(&mut app, Button::Right);
        assert!(app.ui.tools.menu.get_untracked().is_none());
        app.term_mouse_up(click, p, mods);
        let menu = app.ui.tools.menu.get_untracked().unwrap();
        assert!(menu.sticky && !menu.tab);
        assert_eq!(Some(menu.session), app.bottom.session_id(0));
        let disable = Action::TerminalMenu(menu.id, "termToggleStickyScroll");
        app.act(disable.clone()).unwrap();
        assert!(!app.bottom.sticky.enabled);
        assert!(first.sticky().is_none() && second.sticky().is_none());
        assert!(!first.sticky_at(bounds, p));
        app.act(disable).unwrap();
        assert!(!app.bottom.sticky.enabled);
        app.cmd("termToggleStickyScroll").unwrap();
        assert!(first.sticky().is_some() && second.sticky().is_some());

        let stale = press(&mut app, Button::Right);
        let resized = Rect {
            height: bounds.height + 2. * app.bottom.metrics.rh,
            ..bounds
        };
        let rows = app.bottom.metrics.grid(resized).0 as usize;
        app.term_resize(0, resized);
        let frame = wait(&mut app, 0, "resized ConPTY", |f| f.lines.len() == rows);
        app.term_mouse_up(stale, p, mods);
        assert!(app.ui.tools.menu.get_untracked().is_none());
        assert_eq!(first.link_view(), View::from(&frame));
        assert_eq!(second.sticky().unwrap().1, b);

        let after = scroll(&mut app, 1, 0);
        assert_eq!(
            after.marks.last().unwrap().row,
            before.marks.last().unwrap().row
        );
        assert_eq!(draft(&after), draft(&before));
        app.kill_term();
    }
}
