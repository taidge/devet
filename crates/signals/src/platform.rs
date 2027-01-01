#[cfg(windows)]
pub(super) fn play(volume: f64) {
    use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_MEMORY, SND_NODEFAULT, SND_SYNC};
    let bytes = crate::tone::wave(volume);
    // SAFETY: SND_MEMORY interprets the pointer as the start of the complete
    // RIFF buffer. SND_SYNC keeps the call inside the buffer's lifetime.
    unsafe {
        PlaySoundW(
            bytes.as_ptr().cast(),
            std::ptr::null_mut(),
            SND_MEMORY | SND_NODEFAULT | SND_SYNC,
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn run(program: &str, args: &[&str], input: Option<&[u8]>) -> bool {
    use std::{
        io::Write,
        process::{Command, Stdio},
        time::{Duration, Instant},
    };
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    // One small PCM buffer fits in a pipe. Close stdin before waiting for EOF.
    let written = input.is_none_or(|bytes| {
        child
            .stdin
            .take()
            .is_some_and(|mut stdin| stdin.write_all(bytes).is_ok())
    });
    let limit = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return written && status.success(),
            Ok(None) if Instant::now() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                // Avoid retrying a timed-out cue through another backend.
                return true;
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn play(volume: f64) {
    let bytes = crate::tone::wave(volume);
    // Fixed system binaries and arguments only. Never resolve an executable
    // from a workspace, interpolate a PTY string, or invoke a shell.
    let pcm = &bytes[44..];
    for (path, args, data) in [
        (
            "/usr/bin/pw-play",
            &["--raw", "--format=s16", "--channels=1", "--rate=24000", "-"][..],
            pcm,
        ),
        (
            "/usr/bin/paplay",
            &["--raw", "--format=s16le", "--channels=1", "--rate=24000"][..],
            pcm,
        ),
        ("/usr/bin/aplay", &["-q", "-t", "wav"][..], bytes.as_slice()),
    ] {
        if run(path, args, Some(data)) {
            break;
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) fn play(volume: f64) {
    run(
        "/usr/bin/afplay",
        &[
            "-v",
            &volume.to_string(),
            "/System/Library/Sounds/Tink.aiff",
        ],
        None,
    );
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
pub(super) fn play(_: f64) {}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn pcm_pipe_reaches_eof_and_player_failures_allow_fallback() {
    let wave = crate::tone::wave(0.5);
    assert!(run("/usr/bin/cat", &[], Some(&wave)));
    assert!(!run("/usr/bin/false", &[], None));
    assert!(!run("/dev/null", &[], Some(&wave)));
}
