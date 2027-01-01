//! Session-bound terminal appearance commands, including late menu actions.
use super::*;
use crate::terminal_style::{COLORS, ICONS, TabStyle};

fn tab_menu(app: &mut App, session: u64) -> u64 {
    app.act(Action::TerminalTabMenu(session, 44, 55)).unwrap();
    let menu = app.ui.tools.menu.get_untracked().unwrap();
    assert!(menu.tab);
    assert_eq!(menu.session, session);
    assert_eq!(menu.point, (44., 55.));
    assert_eq!(app.bottom.current().unwrap().id, session);
    menu.id
}

fn filter(app: &mut App, value: &str) -> Action {
    set(app.ui.filter, value.to_owned());
    app.choices();
    app.ui.choices.get_untracked()[0].action.clone()
}

fn choose_style(app: &mut App, command: &str, options: &[&str], query: &str, label: &str) {
    app.cmd(command).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), command);
    let rows = app.ui.choices.get_untracked();
    let labels: Vec<_> = rows.iter().map(|row| row.label.as_str()).collect();
    assert_eq!(labels.len(), options.len() + 1);
    assert_eq!(labels.last(), Some(&"Reset to Default"));
    assert_eq!(&labels[..options.len()], options);
    let stale = rows[0].action.clone();
    let pick = filter(app, query);
    let filtered = app.ui.choices.get_untracked();
    assert!(filtered.len() < rows.len());
    assert_eq!(filtered[0].label, label);
    let before = app.bottom.current().unwrap().style.clone();
    app.act(stale).unwrap();
    assert_eq!(app.bottom.current().unwrap().style, before);
    assert_eq!(app.ui.palette.get_untracked(), command);
    app.act(pick).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.focus, Focus::Terminal);
}

fn reset_style(app: &mut App, command: &str) {
    app.cmd(command).unwrap();
    let rows = app.ui.choices.get_untracked();
    let reset = rows.last().unwrap();
    assert_eq!(reset.label, "Reset to Default");
    app.act(reset.action.clone()).unwrap();
}

#[test]
fn appearance_commands_never_create_a_terminal() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, dir.path());
    for cmd in [
        "termRename",
        "termResetName",
        "termChangeIcon",
        "termChangeColor",
    ] {
        assert!(app.cmd(cmd).is_err(), "{cmd}");
        assert!(app.ui.palette.get_untracked().is_empty());
        assert!(app.bottom.tabs.is_empty());
    }
    app.act(Action::TerminalTabMenu(17, 44, 55)).unwrap();
    assert!(app.ui.tools.menu.get_untracked().is_none());
    assert!(app.bottom.tabs.is_empty());
}

#[test]
#[ignore = "uses a pair of local PTYs and restarts one session"]
fn split_tab_appearance_survives_restart_but_old_actions_do_not() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer().set_viewport(1180, 720, 1.).unwrap();
    let mut app = create(&win, dir.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let settle = |app: &mut App| {
        for _ in 0..3 {
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            app.poll();
        }
    };
    app.cmd("splitTerm").unwrap();
    settle(&mut app);
    let [left, right] = app.bottom.pair().unwrap();
    assert_eq!(app.bottom.side(), 1);
    let initial = app.bottom.tabs[0].display_title().to_owned();

    // The tab under the pointer was inactive. Cancel must return focus
    // there, with no change even if a queued confirmation arrives later.
    let first = tab_menu(&mut app, left);
    settle(&mut app);
    assert_eq!(app.ui.tools.menu.get_untracked().unwrap().id, first);
    app.act(Action::TerminalMenu(first, "termRename")).unwrap();
    settle(&mut app);
    assert!(app.ui.tools.menu.get_untracked().is_none());
    assert_eq!(app.ui.palette.get_untracked(), "termRename");
    assert_eq!(app.ui.filter.get_untracked(), initial);
    let cancelled = filter(&mut app, "discard");
    app.cmd("dismiss").unwrap();
    app.act(cancelled).unwrap();
    assert_eq!(app.focus, Focus::Terminal);
    assert_eq!(app.bottom.side(), 0);
    assert_eq!(app.bottom.tabs[0].style, TabStyle::default());

    let name = "构建 α-1";
    app.cmd("termRename").unwrap();
    let earlier = filter(&mut app, "draft");
    let rename = filter(&mut app, name);
    // Both generations have a confirmation at index zero.
    app.act(earlier).unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termRename");
    assert!(app.bottom.tabs[0].style.name.is_none());
    app.act(rename).unwrap();
    assert_eq!(app.bottom.tabs[0].display_title(), name);
    app.cmd("termRename").unwrap();
    assert_eq!(app.ui.filter.get_untracked(), name);
    let blank = filter(&mut app, "");
    app.act(blank).unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.bottom.tabs[0].display_title(), name);
    choose_style(&mut app, "termChangeIcon", ICONS, "RuSt", "rust");
    choose_style(&mut app, "termChangeColor", COLORS, "bLu", "Blue");
    let style = TabStyle {
        name: Some(name.into()),
        icon: Some("rust".into()),
        color: Some("Blue"),
    };
    assert_eq!(app.bottom.tabs[0].style, style);
    assert_eq!(app.bottom.tabs[1].style, TabStyle::default());
    let rows = app.ui.tools.sessions.get_untracked();
    assert!(rows[0].label.contains(name) && !rows[1].label.contains(name));
    assert!(rows[0].active && !rows[1].active);
    assert!(app.ui.tools.panes[0].title.get_untracked().contains(name));
    assert!(!app.ui.tools.panes[1].title.get_untracked().contains(name));
    assert_eq!(
        app.ui.tools.tab_styles.get_untracked(),
        vec![(left, style.clone()), (right, TabStyle::default())]
    );

    // Replacing the process preserves the logical tab but changes its
    // session id. Replaying actions from the old process must be harmless.
    let old_menu = tab_menu(&mut app, left);
    app.act(Action::TerminalMenu(old_menu, "termChangeColor"))
        .unwrap();
    assert_eq!(app.ui.palette.get_untracked(), "termChangeColor");
    let old_pick = filter(&mut app, "Red");
    app.panel_command("restartTerm").unwrap();
    let [fresh, peer] = app.bottom.pair().unwrap();
    assert_ne!(fresh, left);
    assert_eq!(peer, right);
    app.act(old_pick).unwrap();
    app.act(Action::TerminalMenu(old_menu, "termRename"))
        .unwrap();
    app.act(Action::TerminalTabMenu(left, 44, 55)).unwrap();
    assert!(app.ui.tools.menu.get_untracked().is_none());
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.bottom.tabs[0].style, style);
    assert_eq!(app.bottom.tabs[0].display_title(), name);
    assert_eq!(app.ui.tools.tab_styles.get_untracked()[0].0, fresh);

    app.cmd("termResetName").unwrap();
    let tab = &app.bottom.tabs[0];
    assert!(tab.style.name.is_none());
    assert_ne!(tab.display_title(), name);
    assert_eq!(tab.style.icon, style.icon);
    assert_eq!(tab.style.color, style.color);
    reset_style(&mut app, "termChangeIcon");
    assert!(app.bottom.tabs[0].style.icon.is_none());
    assert_eq!(app.bottom.tabs[0].style.color, Some("Blue"));
    reset_style(&mut app, "termChangeColor");
    assert_eq!(app.bottom.tabs[0].style, TabStyle::default());

    let previous = tab_menu(&mut app, fresh);
    app.panel_command("rightTerm").unwrap();
    app.act(Action::TerminalMenu(previous, "termRename"))
        .unwrap();
    assert!(app.ui.palette.get_untracked().is_empty());
    assert_eq!(app.bottom.current().unwrap().id, right);
    app.cmd("termRename").unwrap();
    let late = filter(&mut app, "former peer");
    app.panel_command("killTerm").unwrap();
    app.act(late).unwrap();
    app.act(Action::TerminalTabMenu(right, 44, 55)).unwrap();
    assert!(app.ui.tools.menu.get_untracked().is_none());
    assert!(app.ui.palette.get_untracked().is_empty());
    assert!(!app.bottom.split());
    assert_eq!(app.bottom.tabs.len(), 1);
    assert_eq!(app.bottom.current().unwrap().id, fresh);
    assert_eq!(app.bottom.current().unwrap().style, TabStyle::default());
    app.kill_term();
}

#[test]
#[ignore = "starts a private PTY and changes its process title"]
fn an_alias_hides_but_does_not_discard_later_shell_titles() {
    let root = tempfile::tempdir().unwrap();
    let window = WindowApp::new();
    let mut app = create(&window, root.path());
    app.cmd("newTerm").unwrap();
    let wait = |app: &mut App, expected: Option<&str>| {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            app.poll();
            let tab = app.bottom.current().unwrap();
            let ready = match expected {
                Some(title) => tab.dynamic_title.as_deref() == Some(title),
                None => tab.term.frame().lines.iter().any(|line| !line.is_empty()),
            };
            if ready {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "expected {expected:?}, saw {:?}, exit {:?}",
                tab.dynamic_title,
                tab.exit
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    wait(&mut app, None);
    // Hold the foreground program between titles, so the next prompt
    // cannot restore its own title before the workbench has read it.
    let command = if cfg!(windows) {
        "$Host.UI.RawUI.WindowTitle='devet-one'; Read-Host FIRST; $Host.UI.RawUI.WindowTitle='devet-two'; Read-Host SECOND\r"
    } else {
        "printf '\\033]2;devet-one\\007'; read a; printf '\\033]2;devet-two\\007'; read b\r"
    };
    app.term_write(command.as_bytes());
    wait(&mut app, Some("devet-one"));
    assert!(app.ui.tools.title.get_untracked().contains("devet-one"));
    app.act(Action::Cmd("commands".into())).unwrap();
    app.act(Action::Filter("Terminal: Rename".into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(app.ui.filter.get_untracked(), "devet-one");
    app.act(Action::Filter("Build".into())).unwrap();
    app.act(Action::Cmd("choose".into())).unwrap();
    assert_eq!(app.focus, Focus::Terminal);
    app.term_write(b"\r");
    wait(&mut app, Some("devet-two"));
    assert_eq!(app.bottom.current().unwrap().display_title(), "Build");
    assert!(app.ui.tools.title.get_untracked().contains("Build"));
    app.act(Action::Cmd("termResetName".into())).unwrap();
    assert!(app.ui.tools.title.get_untracked().contains("devet-two"));
    assert!(
        app.ui.tools.sessions.get_untracked()[0]
            .label
            .contains("devet-two")
    );
    app.kill_term();
}

#[test]
#[ignore = "opens a local PTY"]
fn terminal_picker_resolves_contributed_product_ids_and_rejects_removed_ids() {
    use devet_config::theme::extensions::product::ProductTheme;
    let temp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = create(&win, temp.path());
    app.store = None;
    app.panel_command("showTerminal").unwrap();
    let mut theme = ProductTheme::default();
    theme.aliases.insert("my-shell".into(), "terminal".into());
    theme.aliases.insert("unsafe id".into(), "search".into());
    for i in 0..150 {
        theme
            .aliases
            .insert(format!("extra-{i}"), "explorer-view-icon".into());
    }
    let icons = crate::product_icon_ui::Style {
        theme: Some(Arc::new(theme)),
        ..Default::default()
    };
    set(app.ui.product_icons, icons.clone());
    app.cmd("termChangeIcon").unwrap();
    assert!(app.ui.choices.get_untracked().len() <= ICONS.len() + 129);
    let pick = filter(&mut app, "MY-SHELL");
    assert_eq!(app.ui.choices.get_untracked()[0].label, "my-shell");
    app.act(pick).unwrap();
    let current = |app: &App| app.bottom.current().unwrap().style.icon.clone();
    assert_eq!(current(&app).as_deref(), Some("my-shell"));
    app.cmd("termChangeIcon").unwrap();
    let stale = filter(&mut app, "extra-116");
    set(app.ui.product_icons, Default::default());
    app.act(stale).unwrap();
    assert_eq!(current(&app).as_deref(), Some("my-shell"));
    app.cmd("dismiss").unwrap();
    set(app.ui.product_icons, icons);
    app.cmd("termChangeIcon").unwrap();
    app.act(Action::Filter("unsafe".into())).unwrap();
    assert!(app.ui.choices.get_untracked().is_empty());
    app.cmd("dismiss").unwrap();
    app.kill_term();
}
