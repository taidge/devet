//! A visual bell follows the original PTY across panel and editor surfaces.
//! These fixtures generate BEL in the child, never by entering a control key.
use super::*;
use history_tests::{split, wait_prompt};
use std::{fs, io::Write};

const WIDTH: usize = 1600;
const HEIGHT: usize = 1000;
const LONG: u64 = 30_000;

fn configure(app: &mut App, enabled: bool, ms: u64) {
    let dir = app.root.join(".vscode");
    fs::create_dir_all(&dir).unwrap();
    let settings = serde_json::json!({
        "terminal.integrated.enableVisualBell": enabled,
        "terminal.integrated.bellDuration": ms,
    });
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    app.reload_terminal_settings();
    assert_eq!(app.bottom.bell.settings.enabled, enabled);
    assert_eq!(app.bottom.bell.settings.duration, Duration::from_millis(ms));
}

fn session(app: &App, id: u64) -> &Session {
    app.bottom.tabs.iter().find(|tab| tab.id == id).unwrap()
}

fn until(app: &mut App, reason: &str, ready: impl Fn(&App) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.poll();
        if ready(app) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "waiting for {reason}, ringing {:?}",
            app.ui.tools.bells.get_untracked()
        );
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn ring(app: &mut App, id: u64, suffix: &str) {
    // No complete output marker in the echoed command. This also synchronizes
    // the disabled case without relying on the shell's startup latency.
    let output = format!("Build {suffix}");
    let command = if cfg!(windows) {
        format!("[Console]::WriteLine(\"$([char]7)Build $('{suffix}')\")\r")
    } else {
        format!("printf '\\007Build %s\\n' '{suffix}'\r")
    };
    let old = session(app, id).bell_since;
    session(app, id).term.write(command.as_bytes()).unwrap();
    until(app, &output, |app| {
        let tab = session(app, id);
        tab.term
            .frame()
            .lines
            .iter()
            .flatten()
            .any(|s| s.text.contains(&output))
            && (!app.bottom.bell.settings.enabled
                || (tab.bell_since.is_some() && tab.bell_since != old))
    });
    app.poll();
}

fn ringing(app: &App, ids: &[u64]) {
    let mut visible = app.ui.tools.bells.get_untracked();
    let mut expected = ids.to_vec();
    visible.sort_unstable();
    expected.sort_unstable();
    assert_eq!(visible, expected);
    for tab in &app.bottom.tabs {
        assert_eq!(
            tab.bell_since.is_some(),
            ids.contains(&tab.id),
            "session {}",
            tab.id
        );
    }
}

fn bounds(win: &WindowApp, class: &str) -> Vec<Rect> {
    let host = win.app();
    let (tx, rx) = mpsc::channel();
    let mut targets = Vec::new();
    {
        let tree = host.tree();
        let mut stack = tree.roots().to_vec();
        while let Some(id) = stack.pop() {
            let node = tree.node(id).unwrap();
            stack.extend_from_slice(&node.children);
            if node.descriptor.view().classes.iter().any(|c| c == class) {
                targets.push(id);
            }
        }
    }
    // Query dispatch commits the pending tree, so release its read borrow first.
    for id in targets {
        let tx = tx.clone();
        host.scope()
            .request(Query::Bounds(id), move |result| {
                if let Ok(QueryValue::Bounds(rect)) = result {
                    let _ = tx.send(rect);
                }
            })
            .unwrap();
    }
    host.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut rects: Vec<_> = rx
        .try_iter()
        .filter(|r| r.width > 0. && r.height > 0.)
        .collect();
    rects.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
    rects
}

fn paint(win: &WindowApp, name: Option<&str>) -> Vec<u8> {
    win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let mut raster = glory::apace::Raster::new();
    raster.draw(win.renderer()).unwrap();
    if let (Some(dir), Some(file)) = (std::env::var_os("DEVET_TEST_TERMINAL_RASTER"), name) {
        fs::File::create_new(PathBuf::from(dir).join(file))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }
    raster.pixels().to_vec()
}

fn indicators(win: &WindowApp, image: &[u8], class: &str, expected: &[bool]) {
    let areas = bounds(win, class);
    assert_eq!(areas.len(), expected.len(), "{class}: {areas:?}");
    for (rect, shown) in areas.into_iter().zip(expected) {
        let right = ((rect.x + rect.width).ceil() as usize).min(WIDTH);
        let bottom = ((rect.y + rect.height).ceil() as usize).min(HEIGHT);
        let gold = (rect.y as usize..bottom).any(|y| {
            (rect.x as usize..right).any(|x| {
                let i = 4 * (y * WIDTH + x);
                image[i..i + 4] == [0xff, 0xca, 0x68, 0xff]
            })
        });
        assert_eq!(gold, *shown, "bell in {class} at {rect:?}");
    }
}

#[test]
#[ignore = "renders a real split PTY and a moved terminal editor in Glory"]
fn disabled_by_default_then_rings_only_in_the_owning_pane_session_and_editor_tab() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    win.renderer()
        .set_viewport(WIDTH as u32, HEIGHT as u32, 1.)
        .unwrap();
    let mut app = create(&win, tmp.path());
    win.mount(ui::workbench(app.ui, app.bus.clone())).unwrap();
    let measure = |app: &mut App| {
        for _ in 0..3 {
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            app.term_bounds();
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            app.poll();
        }
    };
    app.cmd("splitTerm").unwrap();
    measure(&mut app);
    for side in 0..2 {
        wait_prompt(&mut app, side);
    }
    let [left, right] = app.bottom.pair().unwrap();
    assert!(!app.bottom.bell.settings.enabled);
    ring(&mut app, left, "started");
    ringing(&app, &[]);
    let silent = paint(&win, None);
    indicators(&win, &silent, "term-caption", &[false, false]);
    indicators(&win, &silent, "term-session", &[false, false]);

    configure(&mut app, true, LONG);
    ringing(&app, &[]);
    ring(&mut app, left, "finished");
    ringing(&app, &[left]);
    assert_eq!(app.bottom.current().unwrap().id, right);
    assert_eq!(app.focus, Focus::Terminal);
    assert!(!session(&app, left).unread);
    let inactive = paint(&win, Some("bell-inactive.rgba"));
    indicators(&win, &inactive, "term-caption", &[true, false]);
    indicators(&win, &inactive, "term-session", &[true, false]);
    indicators(&win, &inactive, "terminal-name", &[false]);
    app.cmd("leftTerm").unwrap();
    ringing(&app, &[left]);
    let active = paint(&win, Some("bell.rgba"));
    indicators(&win, &active, "term-caption", &[true, false]);
    indicators(&win, &active, "term-session", &[true, false]);
    indicators(&win, &active, "terminal-name", &[true]);

    ring(&mut app, right, "ready");
    ringing(&app, &[left, right]);
    assert_eq!(app.bottom.current().unwrap().id, left);
    app.cmd("termToEditor").unwrap();
    measure(&mut app);
    assert_eq!(app.terminal_editor_id(), Some(left));
    ringing(&app, &[left, right]);
    let editor = paint(&win, Some("bell-editor.rgba"));
    indicators(&win, &editor, "terminal-editor-tab", &[true]);
    configure(&mut app, false, LONG);
    ringing(&app, &[]);
    indicators(&win, &paint(&win, None), "terminal-editor-tab", &[false]);
    app.kill_term();
}

#[test]
#[ignore = "uses two PTYs, real timer wakeups, restart and shell exit"]
fn repeated_background_bells_extend_the_timeout_without_consuming_unread_or_following_a_restart() {
    let tmp = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = split(&win, tmp.path());
    let [left, right] = app.bottom.pair().unwrap();
    app.cmd("joinTerm").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(right));
    configure(&mut app, true, 800);
    ring(&mut app, left, "queued");
    ringing(&app, &[left]);
    assert!(session(&app, left).unread);
    std::thread::sleep(Duration::from_millis(200));
    ring(&mut app, left, "complete");
    ringing(&app, &[left]);
    let latest = session(&app, left).bell_since.unwrap();
    until(&mut app, "latest bell timeout", |app| {
        session(app, left).bell_since.is_none()
    });
    assert!(latest.elapsed() >= Duration::from_millis(800));
    ringing(&app, &[]);
    assert_eq!(app.bottom.current().unwrap().id, right);
    assert!(session(&app, left).unread);
    assert_eq!(app.ui.tools.sessions.get_untracked()[0].icon, "info");

    app.cmd(&format!("termSelect:{left}")).unwrap();
    assert!(!session(&app, left).unread);
    configure(&mut app, true, LONG);
    ring(&mut app, left, "verified");
    ringing(&app, &[left]);
    configure(&mut app, true, 0);
    ringing(&app, &[]);
    configure(&mut app, true, LONG);
    ring(&mut app, left, "ready");
    app.cmd("restartTerm").unwrap();
    wait_prompt(&mut app, 0);
    let replacement = app.bottom.session_id(0).unwrap();
    assert_ne!(replacement, left);
    ringing(&app, &[]);
    ring(&mut app, replacement, "done");
    ringing(&app, &[replacement]);
    session(&app, replacement).term.write(b"exit\r").unwrap();
    until(&mut app, "shell exit", App::term_exited);
    ringing(&app, &[]);
    assert_eq!(app.ui.tools.sessions.get_untracked()[0].icon, "warning");
    app.kill_term();
}
