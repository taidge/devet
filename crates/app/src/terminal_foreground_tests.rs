//! Check the process actually launched by our fixture, independently of the
//! title the console host happens to publish through OSC.
#![cfg(windows)]

use super::*;
use crate::terminal::Foreground;
use std::fs;

// Inherit the PowerShell console. Give only stdin a pipe, so the child waits
// in a cmd builtin without spawning another process or consuming PTY input.
// Closing the pipe releases it on success, timeout, or parent termination.
const JOB: &str = concat!(
    "$i = New-Object System.Diagnostics.ProcessStartInfo;",
    r#"$i.FileName = "$env:SystemRoot\System32\cmd.exe";"#,
    "$i.Arguments = '/d /q /c set /p hold=waiting';",
    "$i.UseShellExecute = $false;$i.RedirectStandardInput = $true;",
    "$p = [Diagnostics.Process]::Start($i);",
    "try {Set-Content -LiteralPath child.pid -Value $p.Id -Encoding Ascii;",
    "for($n=0; $n -lt 250; $n++) {",
    "if((Test-Path -LiteralPath release.flag) -or $p.WaitForExit(100)){break}",
    "}} finally {$p.StandardInput.Close();",
    "if(!$p.WaitForExit(2000)){$p.Kill()};$p.Dispose()}\r"
);

fn wait_for(app: &mut App, side: usize, test: impl Fn(&Foreground) -> bool) -> Foreground {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        app.poll();
        let tab = &app.bottom.tabs[app.bottom.visible(side).unwrap()];
        if test(&tab.foreground) {
            return tab.foreground.clone();
        }
        assert!(
            tab.exit.is_none() && Instant::now() < deadline,
            "pane {side}: last report {:?}, exit {:?}",
            tab.foreground,
            tab.exit
        );
        std::thread::sleep(Duration::from_millis(30));
    }
}

fn idle(app: &mut App, side: usize) -> Foreground {
    let shell = app.bottom.tabs[app.bottom.visible(side).unwrap()]
        .title
        .clone();
    wait_for(app, side, |p| {
        !p.has_children
            && p.pid.is_some()
            && p.name
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case(&shell))
    })
}

fn check_labels(app: &App, side: usize, label: &str, shell: &str) {
    let index = app.bottom.visible(side).unwrap();
    let tab = &app.bottom.tabs[index];
    let (title, detail) = tab.label_pair(&app.bottom.labels);
    assert_eq!(title, label);
    assert_eq!(detail, format!("type={shell}"));
    let rows = app.ui.tools.sessions.get_untracked();
    assert!(rows[index].label.ends_with(&title));
    assert!(rows[index].detail.ends_with(&detail));
    assert!(
        app.ui.tools.panes[side]
            .title
            .get_untracked()
            .contains(&title)
    );
}

#[test]
#[ignore = "tracks a short-lived cmd child of a real Windows PowerShell ConPTY"]
fn foreground_and_templates_follow_only_the_owning_session_until_the_child_exits() {
    let dir = tempfile::tempdir().unwrap();
    let win = WindowApp::new();
    let mut app = history_tests::split(&win, dir.path());
    let [left, right] = app.bottom.pair().unwrap();
    let launch = app.bottom.tabs[0].title.clone();
    let source = app.bottom.tabs[0].history_shell().to_owned();
    let parent = idle(&mut app, 0);
    let peer = idle(&mut app, 1);
    assert_ne!(parent.pid, peer.pid);
    let settings = dir.path().join(".vscode");
    fs::create_dir_all(&settings).unwrap();
    fs::write(
        settings.join("settings.json"),
        serde_json::json!({
            "terminal.integrated.tabs.title": "job=${process}",
            "terminal.integrated.tabs.description": "type=${shellType}"
        })
        .to_string(),
    )
    .unwrap();
    app.reload_terminal_settings();
    let original = format!("job={}", app.bottom.tabs[0].process_name());
    let other = format!("job={}", app.bottom.tabs[1].process_name());
    check_labels(&app, 0, &original, "pwsh");
    check_labels(&app, 1, &other, "pwsh");

    // The left pane is visible but inactive. A process notification should
    // repaint it without moving focus or changing the right pane.
    app.bottom.at(0).unwrap().write(JOB.as_bytes()).unwrap();
    let child = wait_for(&mut app, 0, |p| {
        p.has_children
            && p.name
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("cmd"))
            && p.pid.is_some()
            && fs::read_to_string(dir.path().join("child.pid"))
                .ok()
                .and_then(|s| s.trim().parse::<u32>().ok())
                == p.pid
    });
    assert_ne!(child.pid, parent.pid);
    assert_eq!(app.bottom.side(), 1);
    let tab = &app.bottom.tabs[0];
    assert_eq!(tab.title, launch);
    assert_eq!(tab.history_shell(), source);
    assert_eq!(Some(tab.process_name()), child.name.as_deref());
    check_labels(&app, 0, &format!("job={}", tab.process_name()), "cmd");
    assert_eq!(app.bottom.tabs[1].foreground, peer);
    check_labels(&app, 1, &other, "pwsh");

    app.cmd("leftTerm").unwrap();
    app.cmd("termRename").unwrap();
    app.act(Action::Filter("Build".into())).unwrap();
    app.cmd("choose").unwrap();
    assert_eq!(app.bottom.tabs[0].display_title(), "Build");
    check_labels(&app, 0, "Build", "cmd");
    fs::write(dir.path().join("release.flag"), b"done").unwrap();
    let restored = idle(&mut app, 0);
    assert_eq!(restored.pid, parent.pid);
    assert!(
        app.bottom.tabs[0]
            .process_name()
            .eq_ignore_ascii_case(&launch)
    );
    assert_eq!(app.bottom.tabs[0].display_title(), "Build");
    check_labels(&app, 0, "Build", "pwsh");
    app.cmd("termResetName").unwrap();
    check_labels(&app, 0, &original, "pwsh");
    assert_eq!(app.bottom.tabs[0].history_shell(), source);

    // A queued event identifies a session, not the mutable slot at index 0.
    app.cmd("killTerm").unwrap();
    assert_eq!(app.bottom.session_id(0), Some(right));
    app.term_event(left, Event::Process(child));
    assert_eq!(app.bottom.tabs[0].foreground, peer);
    check_labels(&app, 0, &other, "pwsh");
    app.kill_term();
}
