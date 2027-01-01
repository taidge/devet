//! Windows adapters can acknowledge disconnect and subsequently take the
//! debuggee down as they exit. Exercise the same adapter on a disposable
//! helper before giving it a process chosen by the user.
use super::*;
use std::{
    io::{BufRead, BufReader, Write},
    os::windows::process::CommandExt,
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

struct Helper(Child);
impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn ping(helper: &mut Helper, replies: &mpsc::Receiver<()>) -> bool {
    helper
        .0
        .stdin
        .as_mut()
        .is_some_and(|input| writeln!(input, "ping").is_ok())
        && replies.recv_timeout(Duration::from_secs(2)).is_ok()
        && matches!(helper.0.try_wait(), Ok(None))
}

pub(super) fn check(launch: &dap::Launch, stop: &AtomicBool) -> Result<(), String> {
    verify(launch, stop)
        .map_err(|e| format!("Attach blocked · {e}. The requested PID was not attached."))
}

fn verify(launch: &dap::Launch, stop: &AtomicBool) -> Result<(), String> {
    let mut cmd = Command::new(env::current_exe().map_err(|e| e.to_string())?);
    #[cfg(not(test))]
    cmd.arg("--devet-dap-probe");
    #[cfg(test)]
    cmd.args(["--exact", "dap_probe_child", "--nocapture"])
        .env("DEVET_DAP_PROBE_CHILD", "1");
    let mut helper = Helper(
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .creation_flags(0x08000000)
            .spawn()
            .map_err(|e| format!("Cannot start the detach check: {e}"))?,
    );
    let stdout = helper.0.stdout.take().unwrap();
    let (tx, replies) = mpsc::channel();
    thread::spawn(move || {
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if line.ends_with("devet-alive") && tx.send(()).is_err() {
                break;
            }
        }
    });
    if !ping(&mut helper, &replies) {
        return Err("Cannot contact the detach check".into());
    }
    let probe = dap::Launch {
        adapter: launch.adapter.clone(),
        args: launch.args.clone(),
        root: launch.root.clone(),
        adapter_id: launch.adapter_id.clone(),
        arguments: json!({"pid":helper.0.id()}),
        points: Default::default(),
    };
    let (tx, events) = mpsc::channel();
    let client =
        dap::Client::start_session(probe, Default::default(), true, vec![], move |state| {
            let _ = tx.send(state);
        })?;
    let deadline = Instant::now() + Duration::from_secs(18);
    let mut pausing = false;
    let mut detaching = false;
    let result = loop {
        if stop.load(Ordering::Acquire) {
            return Err("Cancelled detach check".into());
        }
        if Instant::now() >= deadline {
            return Err("Detach check timed out".into());
        }
        let state = match events.recv_timeout(Duration::from_millis(60)) {
            Ok(state) => state,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => return Err("Lost the detach check".into()),
        };
        match state.phase {
            Phase::Running if !pausing && !detaching => {
                pausing = true;
                client.send(Control::Pause)?;
            }
            Phase::Paused if !detaching => {
                detaching = true;
                client.send(Control::Stop)?;
            }
            Phase::Ended => break state,
            _ => {}
        }
    };
    // A DAP success reply alone is insufficient. Verify the process can
    // still perform new work after adapter teardown, not just that it exists.
    if !detaching {
        return Err(format!(
            "Could not attach and pause the test process ({})",
            result.info
        ));
    }
    if !ping(&mut helper, &replies) {
        return Err(format!(
            "Adapter failed to preserve the test process on detach ({})",
            result.info
        ));
    }
    if !result.detached {
        return Err(format!(
            "Adapter did not exit cleanly after detach ({})",
            result.info
        ));
    }
    thread::sleep(Duration::from_millis(250));
    if !ping(&mut helper, &replies) {
        return Err("Adapter failed to preserve the test process on detach".into());
    }
    Ok(())
}
