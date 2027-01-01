//! Exercise the actual shell, command boundaries and both workbench panes.
//! Only the commands below write to disk, inside the fixture directory.
use super::*;
use crate::terminal::{Frame, history::Entry};
use std::fs;
use wingy::keyboard::{Key, NamedKey as K};

#[test]
fn clipboard_formats_use_the_frozen_output_without_prompts_or_neighboring_commands() {
    let bytes = concat!(
        "\x1b]633;A\x07$ \x1b]633;B\x07echo first\r\n",
        "\x1b]633;C\x07\x1b[31m<ok>&\x1b[0m\r\nsecond\r\n\x1b]633;D;0\x07",
        "\x1b]633;A\x07$ \x1b]633;B\x07quiet\r\n",
        "\x1b]633;C\x07\x1b]633;D;0\x07",
    );
    let mut buffer = crate::terminal::Buffer::from_ansi(6, 40, 100, bytes.as_bytes(), 29, 7);
    let entries = buffer.recent_commands();
    assert_eq!(entries.len(), 2);
    let command = "echo first";
    let output = "<ok>&\nsecond";
    let metrics = Metrics::with_spacing(
        18.5,
        crate::terminal_metrics::Spacing {
            line_height: 1.5,
            letter_spacing: 2.,
        },
    );
    for (kind, text) in [
        (TerminalCopy::Command, command),
        (TerminalCopy::CommandAndOutput, "echo first\n<ok>&\nsecond"),
        (TerminalCopy::Output, output),
        (TerminalCopy::OutputAsHtml, output),
    ] {
        let (plain, html) =
            history::output_data(&mut buffer, &entries[1], kind, metrics, Default::default())
                .unwrap();
        assert_eq!(plain, text);
        if kind == TerminalCopy::OutputAsHtml {
            let html = html.unwrap();
            assert!(html.contains("font-size: 18.5px;"));
            assert!(html.contains("letter-spacing: 2px;"));
            assert!(html.contains("line-height: 39px;"));
            assert!(html.contains("&lt;ok&gt;&amp;") && html.contains("second"));
            assert!(!html.contains("<ok>") && !html.contains(command) && !html.contains("quiet"));
        } else {
            assert!(html.is_none());
        }
        let quiet =
            history::output_data(&mut buffer, &entries[0], kind, metrics, Default::default());
        if kind == TerminalCopy::Command {
            assert_eq!(quiet.unwrap(), ("quiet".into(), None));
        } else {
            assert!(quiet.is_err());
        }
    }
}

#[test]
fn short_output_picker_scrolls_actions_independently_from_the_read_only_preview() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(390, 320, 1.).unwrap();
    let mut app = create(&win, dir.path());
    set(app.ui.palette, "termHistoryOutput".into());
    set(app.ui.review, "Output\n".repeat(120));
    set(app.ui.choices, ui::terminal_output_rows(11, 4, true));
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = || win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    settle();
    let preview = app.ui.review_node.get_untracked().unwrap();
    let choices = app.ui.choices_node.get_untracked().unwrap();
    let y = |id| {
        let (tx, rx) = std::sync::mpsc::channel();
        win.app()
            .scope()
            .request(Query::Scroll(id), move |v| {
                if let Ok(QueryValue::Scroll { y, .. }) = v {
                    let _ = tx.send(y);
                }
            })
            .unwrap();
        settle();
        rx.try_recv().unwrap()
    };
    app.terminal_output_key(&Key::Named(K::PageDown), false);
    settle();
    let page = y(preview);
    assert!(page > 0.);
    app.terminal_output_key(&Key::Named(K::ArrowUp), false);
    settle();
    assert_eq!(app.choice, 4);
    assert!(app.ui.choices.get_untracked()[4].active);
    assert!(y(choices) > 0.);
    assert_eq!(y(preview), page);
    app.terminal_output_key(&Key::Named(K::Tab), false);
    settle();
    assert_eq!(app.choice, 0);
    assert_eq!(y(choices), 0.);
    assert_eq!(y(preview), page);
    app.terminal_output_key(&Key::Named(K::Home), false);
    settle();
    assert_eq!(y(preview), 0.);
}

pub(super) fn split(win: &WindowApp, root: &Path) -> App {
    let mut app = create(win, root);
    // A fixed grid keeps native PowerShell prompt width independent of the
    // test runner's window and avoids resizing the PTYs during a preview.
    app.bottom.bounds = [0., 1530., 0., 0.].map(|x| Rect {
        x,
        y: 100.,
        width: 1520.,
        height: 252.,
    });
    app.cmd("splitTerm").unwrap();
    for side in 0..2 {
        wait_prompt(&mut app, side);
    }
    app
}

// After OSC 633 C the command's B marker is still present. A PTY read
// can deliver all printed output before D and the following prompt.
pub(super) fn input_prompt(frame: &Frame) -> bool {
    frame
        .marks
        .last()
        .is_some_and(|m| m.command.is_some() && m.executed.is_none() && m.end.is_none())
}

#[test]
fn printed_output_before_osc_d_is_not_an_input_prompt() {
    let mut stream = String::new();
    for (chunk, ready) in [
        ("\x1b]633;A\x07PS> \x1b]633;B\x07", true),
        ("echo ready\r\n\x1b]633;C\x07ready\r\n", false),
        ("\x1b]633;D;0\x07", false),
        ("\x1b]633;A\x07PS> ", false),
        ("\x1b]633;B\x07", true),
    ] {
        stream.push_str(chunk);
        let frame = crate::terminal::Buffer::from_ansi(6, 40, 0, stream.as_bytes(), 0, 1).frame(0);
        assert_eq!(input_prompt(&frame), ready, "{chunk:?}");
    }
}

pub(super) fn wait_prompt(app: &mut App, side: usize) {
    wait(app, side, "initial prompt", |f| {
        if cfg!(windows) {
            input_prompt(f)
        } else {
            f.lines.iter().any(|line| !line.is_empty())
        }
    });
}

pub(super) fn wait(
    app: &mut App,
    side: usize,
    reason: &str,
    ready: impl Fn(&Frame) -> bool,
) -> Frame {
    let deadline = Instant::now() + Duration::from_secs(35);
    let mut stable = None;
    loop {
        app.poll();
        let frame = app.bottom.at(side).unwrap().frame();
        // The prompt marker and PSReadLine's final cursor sequence can
        // arrive in separate reads. Take the snapshot after both settle.
        let state = ready(&frame).then_some((frame.revision, frame.top));
        if state.is_some() && stable == state {
            app.term_frame();
            return frame;
        }
        stable = state;
        assert!(
            Instant::now() < deadline,
            "pane {side}, waiting for {reason}, marks {:?}, screen {:?}",
            frame.marks,
            frame.lines
        );
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn read(file: &str) -> String {
    let cmd = if cfg!(windows) { "Get-Content" } else { "cat" };
    format!("{cmd} {file}")
}

fn send(app: &App, side: usize, command: &str) {
    let input = if cfg!(windows) {
        // Rely entirely on the real integrated PowerShell prompt.
        format!("{command}\r")
    } else {
        // Unix shells do not all provide OSC markers. Emit the same visible
        // prompt, command text and A/B/C/D markers in the temporary shell.
        assert!(!command.contains('\''));
        format!(
            "printf '\\033]633;A\\007$ \\033]633;B\\007%s\\n\\033]633;C\\007' '{command}'; {command}; printf '\\033]633;D;%s\\007' $?\r"
        )
    };
    app.bottom
        .at(side)
        .unwrap()
        .write(input.as_bytes())
        .unwrap();
}

fn entries(app: &App, side: usize) -> Vec<Entry> {
    app.bottom
        .at(side)
        .unwrap()
        .source()
        .capture()
        .recent_commands()
}

pub(super) fn run(app: &mut App, side: usize, command: &str) -> Entry {
    let prior = entries(app, side).first().map(|e| e.row);
    send(app, side, command);
    wait(app, side, command, |frame| {
        frame
            .marks
            .iter()
            .any(|mark| mark.exit.is_some() && prior.is_none_or(|row| mark.row > row))
            && (!cfg!(windows) || input_prompt(frame))
    });
    let history = entries(app, side);
    let latest = history
        .first()
        .unwrap_or_else(|| panic!("missing {command}"));
    assert_eq!(latest.command, command, "{history:?}");
    assert_eq!(latest.exit, Some(0));
    assert!(!latest.running);
    latest.clone()
}

fn select(app: &mut App, text: &str) -> Action {
    app.act(Action::Filter(text.into())).unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0].action, Action::TerminalHistory(..)));
    rows[0].action.clone()
}

#[cfg(windows)]
#[test]
#[ignore = "starts a PowerShell session and resizes the live ConPTY to a split panel"]
fn conpty_split_preserves_all_lines_of_the_last_command_output() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("devet-alacritty-split");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("notes.txt"), "First\nSecond\nThird linked row\n").unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, &root);
    app.bottom.bounds[0] = Rect {
        x: 0.,
        y: 110.,
        width: 1020.,
        height: 214.,
    };
    app.cmd("showTerminal").unwrap();
    wait_prompt(&mut app, 0);
    let cmd = read("notes.txt");
    run(&mut app, 0, &cmd);
    app.cmd("splitTerm").unwrap();
    app.term_resize(
        0,
        Rect {
            x: 0.,
            y: 110.,
            width: 428.,
            height: 190.,
        },
    );
    wait_prompt(&mut app, 1);
    wait(&mut app, 0, "ConPTY split repaint", |f| {
        f.cols < 56
            && f.lines
                .iter()
                .any(|line| line.iter().any(|s| s.text.contains("Third linked row")))
    });
    let mut buffer = app.bottom.at(0).unwrap().source().capture();
    let current = buffer.recent_commands();
    assert_eq!(current.len(), 1, "{current:?}");
    assert_eq!(current[0].command, cmd);
    assert_eq!(
        buffer.command_output(&current[0]),
        "First\nSecond\nThird linked row"
    );
    assert_eq!(
        buffer
            .text((buffer.base(), 0), (buffer.bottom(), 55))
            .matches(&cmd)
            .count(),
        1
    );
    app.kill_term();
}

#[test]
#[ignore = "starts a split PTY with integrated PowerShell or an OSC-emitting Unix shell"]
fn history_deduplicates_and_previews_without_replaying_or_scrolling_the_other_pane() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let alpha = root.join("alpha.txt");
    fs::write(&alpha, "OLDER-OUTPUT\n").unwrap();
    fs::write(root.join("beta.txt"), "BETWEEN-OUTPUT\n").unwrap();
    fs::write(root.join("peer.txt"), "RIGHT-ONLY\n").unwrap();
    let tail = (0..56)
        .map(|n| format!("TAIL-OUTPUT-{n}\n"))
        .collect::<String>();
    fs::write(root.join("tail.txt"), tail).unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, root);
    let peer = read("peer.txt");
    run(&mut app, 1, &peer);
    let other = app.bottom.at(1).unwrap().frame();
    app.cmd("leftTerm").unwrap();
    let command = if cfg!(windows) {
        "Add-Content count.txt tick -Encoding Ascii; Get-Content alpha.txt"
    } else {
        "echo tick >> count.txt; cat alpha.txt"
    };
    let first = run(&mut app, 0, command);
    let beta = read("beta.txt");
    run(&mut app, 0, &beta);
    fs::write(&alpha, "LATEST-ONLY\nSECOND-LINE\n").unwrap();
    let latest = run(&mut app, 0, command);
    assert!(latest.row > first.row && latest.output.is_some());
    let tail = read("tail.txt");
    run(&mut app, 0, &tail);
    app.bottom.at(0).unwrap().scroll(3);
    let original = wait(&mut app, 0, "manual scroll", |f| f.scrollback == 3);
    assert!(latest.row < original.top);

    app.show_editor_theme().unwrap();
    app.act(Action::Filter("Devet Light".into())).unwrap();
    assert_eq!(app.bottom.at(0).unwrap().frame().scrollback, 3);
    assert!(app.dismiss_editor_theme());
    assert_eq!(app.bottom.at(0).unwrap().frame().top, original.top);

    app.cmd("termHistory").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termHistory");
    let rows = app.ui.choices.get_untracked();
    let labels = rows.iter().map(|r| r.label.as_str()).collect::<Vec<_>>();
    assert_eq!(labels, [tail.as_str(), command, beta.as_str()]);
    assert!(rows[1].detail.contains("Exit 0"));
    let stale = rows[0].action.clone();
    let filtered = select(&mut app, "aLpHa");
    assert!(matches!(filtered, Action::TerminalHistory(_, 1)));
    app.act(stale).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termHistory");
    let preview = app.ui.tools.panes[0].link_view();
    assert!((preview.top..preview.top + preview.rows).contains(&latest.row));
    assert_eq!(app.bottom.at(0).unwrap().frame().top, original.top);
    app.cmd("termHistoryOutput").unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termHistoryOutput");
    let output = app.ui.review.get_untracked();
    app.act(Action::Filter("cannot edit output".into()))
        .unwrap();
    assert_eq!(app.ui.review.get_untracked(), output);
    for expected in [command, "LATEST-ONLY", "SECOND-LINE"] {
        assert!(output.contains(expected), "{output}");
    }
    for unexpected in [
        "OLDER-OUTPUT",
        "BETWEEN-OUTPUT",
        "TAIL-OUTPUT",
        "RIGHT-ONLY",
    ] {
        assert!(!output.contains(unexpected), "{output}");
    }
    let (tx, rx) = std::sync::mpsc::channel();
    app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
        tx.send((text, html)).unwrap();
        Ok(())
    }));
    let rows = app.ui.choices.get_untracked();
    let Action::TerminalHistoryCopy(token, 1, TerminalCopy::Command) = rows[1].action else {
        panic!("copy target must use original index");
    };
    let copy = rows[1].action.clone();
    app.act(Action::TerminalHistoryCopy(token, 0, TerminalCopy::Command))
        .unwrap();
    app.act(Action::TerminalHistoryCopy(
        token + 1,
        1,
        TerminalCopy::Command,
    ))
    .unwrap();
    let active = app.bottom.active;
    let other_tab = app.bottom.visible(1).unwrap();
    app.bottom.select(other_tab);
    app.act(copy.clone()).unwrap();
    app.bottom.select(active);
    assert!(rx.try_recv().is_err());
    app.terminal_output_key(&Key::Named(K::ArrowUp), false);
    app.terminal_output_key(&Key::Named(K::Enter), true);
    assert!(rx.try_recv().is_err());
    app.terminal_output_key(&Key::Named(K::Enter), false);
    let (plain, html) = rx.try_recv().unwrap();
    assert_eq!(plain, "LATEST-ONLY\nSECOND-LINE");
    assert!(html.unwrap().contains("LATEST-ONLY"));
    for (item, expected) in [
        (&rows[1], command.to_owned()),
        (&rows[2], format!("{command}\n{plain}")),
        (&rows[3], plain),
    ] {
        app.act(item.action.clone()).unwrap();
        assert_eq!(rx.try_recv().unwrap(), (expected, None));
    }
    assert_eq!(app.ui.review.get_untracked(), output);
    app.terminal_output_key(&Key::Named(K::Escape), true);
    assert_eq!(app.ui.palette.get_untracked(), "termHistoryOutput");
    app.act(Action::Cmd("dismiss".into())).unwrap();
    app.act(copy).unwrap();
    assert!(rx.try_recv().is_err());
    assert_eq!(app.ui.palette.get_untracked(), "termHistory");
    assert_eq!(app.ui.filter.get_untracked(), "aLpHa");
    assert_eq!(app.ui.choices.get_untracked()[0].label, command);
    app.cmd("dismiss").unwrap();
    app.act(filtered).unwrap();
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.ui.tools.panes[0].link_view().top, original.top);
    assert_eq!(app.bottom.at(0).unwrap().frame().top, original.top);

    app.cmd("termHistory").unwrap();
    select(&mut app, "alpha");
    app.cmd("choose").unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.bottom.current().unwrap().flash, Some(latest.row));
    wait(&mut app, 0, "selected command", |f| {
        (f.top..f.top + f.lines.len()).contains(&latest.row)
    });
    assert_eq!(app.bottom.at(1).unwrap().frame().top, other.top);
    // Wait for the next real command to complete before counting writes.
    // This also detects a picker that pasted the old command into the prompt.
    run(&mut app, 0, &read("count.txt"));
    let count = fs::read_to_string(root.join("count.txt")).unwrap();
    assert_eq!(count.lines().collect::<Vec<_>>(), ["tick", "tick"]);
    app.cmd("rightTerm").unwrap();
    app.cmd("termHistory").unwrap();
    let rows = app.ui.choices.get_untracked();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].label, peer);
    app.cmd("dismiss").unwrap();
    app.kill_term();
}

#[test]
#[ignore = "evicts real PTY scrollback and replaces one split terminal session"]
fn history_rejects_evicted_rows_and_does_not_redirect_old_actions_to_a_new_session() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("before.txt"), "BEFORE-SPILL\n").unwrap();
    fs::write(root.join("after.txt"), "AFTER-SPILL\n").unwrap();
    let mut spill = (0..4150)
        .map(|n| format!("overflow-{n}\n"))
        .collect::<String>();
    spill.push_str("HISTORY-EVICTED\n");
    fs::write(root.join("spill.txt"), spill).unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, root);
    let prior = run(&mut app, 1, &read("before.txt"));
    app.cmd("termHistory").unwrap();
    let evicted = select(&mut app, "before.txt");
    // Simulate output arriving while the history picker owns keyboard focus.
    send(&app, 1, &read("spill.txt"));
    wait(&mut app, 1, "eviction", |f| {
        f.base > prior.row
            && f.lines.iter().any(|line| {
                line.iter()
                    .map(|s| s.text.as_str())
                    .collect::<String>()
                    .contains("HISTORY-EVICTED")
            })
    });
    assert!(entries(&app, 1).iter().all(|e| e.row > prior.row));
    // The read-only result belongs to the picker snapshot, even now that
    // the live terminal has evicted it. Actual navigation must still fail.
    app.cmd("termHistoryOutput").unwrap();
    assert!(app.ui.review.get_untracked().contains("BEFORE-SPILL"));
    let (tx, rx) = std::sync::mpsc::channel();
    app.bottom.clipboard_sink = Some(Box::new(move |text, html| {
        tx.send((text, html)).unwrap();
        Ok(())
    }));
    let action = app.ui.choices.get_untracked()[3].action.clone();
    app.act(action).unwrap();
    assert_eq!(rx.try_recv().unwrap(), ("BEFORE-SPILL".to_owned(), None));
    app.terminal_output_key(&Key::Named(K::Escape), false);
    let current = app.ui.choices.get_untracked()[0].action.clone();
    assert!(evicted != current);
    app.act(evicted).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termHistory");
    assert!(app.act(current).is_err());
    assert_eq!(app.bottom.term().unwrap().frame().scrollback, 0);
    if app.ui.palette.get_untracked() == "termHistory" {
        app.cmd("dismiss").unwrap();
    }

    run(&mut app, 1, &read("after.txt"));
    app.cmd("termHistory").unwrap();
    let old = select(&mut app, "after.txt");
    let pair = app.bottom.pair().unwrap();
    app.cmd("restartTerm").unwrap();
    let replacement = app.bottom.pair().unwrap();
    assert_eq!(replacement[0], pair[0]);
    assert_ne!(replacement[1], pair[1]);
    wait_prompt(&mut app, 1);
    run(&mut app, 1, &read("before.txt"));
    app.cmd("termHistory").unwrap();
    let fresh = select(&mut app, "before.txt");
    assert!(old != fresh);
    app.act(old).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termHistory");
    assert!(app.ui.choices.get_untracked()[0].action == fresh);
    assert!(app.bottom.current().unwrap().flash.is_none());
    assert!(app.bottom.at(0).unwrap().frame().scrollback == 0);
    app.cmd("dismiss").unwrap();
    app.kill_term();
}
