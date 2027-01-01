//! Process trees with bounded, independently drained stdout and stderr.
//! A worker owns each child until it is reaped, including during UI teardown.
#[cfg(test)]
#[path = "runner_tests.rs"]
mod tests;
use super::{Background, Plan, Step};
use std::{
    io::{self, Read},
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender, TrySendError},
    },
    thread,
    time::{Duration, Instant},
};

/// A sequential plan can keep this many watched dependencies plus one
/// foreground command alive. Both event queues are shared across all steps.
pub(crate) const MAX_BACKGROUND: usize = 8;
const CHECK: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub enum Event {
    Start(usize),
    /// A watched step entered a build cycle or became idle.
    Activity {
        step: usize,
        busy: bool,
    },
    /// Still waiting for the first start marker (false) or end marker (true).
    Waiting {
        step: usize,
        started: bool,
    },
    /// All dependencies reached readiness. The worker retains the watchers.
    Ready,
    Line {
        step: usize,
        stderr: bool,
        text: String,
    },
    Exit {
        step: usize,
        code: Option<i32>,
    },
    Done {
        success: bool,
        cancelled: bool,
        error: Option<String>,
    },
}

struct Sink {
    tx: SyncSender<Event>,
    stop: Arc<AtomicBool>,
    queued: Arc<AtomicBool>,
    wake: Box<dyn Fn() + Send>,
}
impl Sink {
    fn send(&self, mut event: Event) -> bool {
        // Keep backpressure on noisy builds, but cancellation must be able to
        // reap children even if the UI has not drained the queue yet.
        loop {
            match self.tx.try_send(event) {
                Ok(()) => break,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(pending)) => {
                    if self.stop.load(Ordering::Acquire) && !matches!(pending, Event::Done { .. }) {
                        return false;
                    }
                    event = pending;
                    thread::sleep(Duration::from_millis(3));
                }
            }
        }
        if !self.queued.swap(true, Ordering::AcqRel) {
            (self.wake)();
        }
        true
    }
}

pub struct Run {
    stop: Arc<AtomicBool>,
    queued: Arc<AtomicBool>,
    rx: Option<Receiver<Event>>,
    finished: Receiver<()>,
}

impl Run {
    pub fn start(
        plan: Plan,
        keep_going: bool,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        Self::start_with_output(plan, keep_going, false, wake)
    }
    /// Preserve one complete JSON value per stdout line. A truncated value
    /// must never be accepted as a different record by a consumer.
    pub fn start_json(plan: Plan, wake: impl Fn() + Send + 'static) -> Result<Self, String> {
        Self::start_with_output(plan, false, true, wake)
    }

    fn start_with_output(
        plan: Plan,
        keep_going: bool,
        json: bool,
        wake: impl Fn() + Send + 'static,
    ) -> Result<Self, String> {
        if plan.steps.is_empty() {
            return Err("Empty task".into());
        }
        if plan.steps.iter().filter(|s| s.background.is_some()).count() > MAX_BACKGROUND {
            return Err(format!(
                "A task plan can have at most {MAX_BACKGROUND} background steps"
            ));
        }
        let (tx, rx) = mpsc::sync_channel(if json { 8 } else { 256 });
        let (done, finished) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let queued = Arc::new(AtomicBool::new(false));
        let sink = Sink {
            tx,
            stop: stop.clone(),
            queued: queued.clone(),
            wake: Box::new(wake),
        };
        let cancel = stop.clone();
        thread::Builder::new()
            .name("devet-task".into())
            .spawn(move || {
                let result = execute(plan, keep_going, json, &cancel, &sink);
                let cancelled = cancel.load(Ordering::Acquire);
                sink.send(Event::Done {
                    success: !cancelled && matches!(result, Ok(true)),
                    cancelled,
                    error: result.err(),
                });
                let _ = done.send(());
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            stop,
            queued,
            rx: Some(rx),
            finished,
        })
    }

    pub fn cancel(&self) {
        self.stop.store(true, Ordering::Release);
    }
    pub fn drain(&self) -> Vec<Event> {
        self.queued.store(false, Ordering::Release);
        self.rx.as_ref().unwrap().try_iter().take(256).collect()
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        self.cancel();
        self.rx.take();
        let _ = self.finished.recv_timeout(Duration::from_secs(2));
    }
}

struct Watcher {
    begins: regex::Regex,
    ends: regex::Regex,
    busy: bool,
    ready: bool,
    warned: Option<bool>,
}

impl Watcher {
    fn new(b: &Background) -> Result<Self, String> {
        Ok(Self {
            begins: crate::config::background_regex(&b.begins)?,
            ends: crate::config::background_regex(&b.ends)?,
            busy: b.active_on_start,
            ready: false,
            warned: None,
        })
    }

    fn waiting(&mut self, elapsed: Duration) -> Option<bool> {
        let threshold = Duration::from_secs(if self.busy { 10 } else { 5 });
        if self.ready || self.warned == Some(self.busy) || elapsed < threshold {
            return None;
        }
        self.warned = Some(self.busy);
        self.warned
    }
}

struct Process {
    step: usize,
    child: Child,
    group: group::Group,
    watcher: Option<Watcher>,
    closed: u8,
    exit: Option<ExitStatus>,
    started: Instant,
    deadline: Instant,
}

impl Process {
    fn spawn(
        step: usize,
        spec: &Step,
        watcher: Option<Watcher>,
        json: bool,
        tx: &Output,
    ) -> io::Result<Self> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(&spec.args)
            .current_dir(&spec.cwd)
            .envs(&spec.env)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd.spawn()?;
        let group = match group::Group::attach(&child) {
            Ok(g) => g,
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        // Install the cleanup guard before spawning either reader.
        let started = Instant::now();
        let mut process = Self {
            step,
            child,
            group,
            watcher,
            closed: 0,
            exit: None,
            started,
            deadline: started,
        };
        reader(
            process.child.stdout.take().unwrap(),
            step,
            false,
            json,
            tx.clone(),
        )?;
        reader(
            process.child.stderr.take().unwrap(),
            step,
            true,
            false,
            tx.clone(),
        )?;
        Ok(process)
    }

    fn poll(&mut self, now: Instant) -> io::Result<Option<ExitStatus>> {
        if self.exit.is_none() {
            self.exit = self.try_exit()?;
            self.deadline = now + Duration::from_secs(2);
        }
        // The process can exit before its output arrives. Drain both streams
        // before interpreting a short-lived watcher's final readiness marker.
        Ok(self
            .exit
            .filter(|_| self.closed == 2 || now >= self.deadline))
    }

    fn try_exit(&mut self) -> io::Result<Option<ExitStatus>> {
        // An exited watcher can leave grandchildren writing to the pipes
        // indefinitely. On Linux keep the leader unreaped while signalling the
        // group, so the old numeric ID cannot be recycled for another command.
        #[cfg(target_os = "linux")]
        if self.watcher.is_some() {
            // SAFETY: waitid writes a single siginfo_t. WNOWAIT keeps the
            // child waitable, and a zero pid means there was no exit yet.
            let exited = unsafe {
                let mut info: libc::siginfo_t = std::mem::zeroed();
                if libc::waitid(
                    libc::P_PID,
                    self.child.id(),
                    &mut info,
                    libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
                ) == -1
                {
                    let e = io::Error::last_os_error();
                    return if e.kind() == io::ErrorKind::Interrupted {
                        Ok(None)
                    } else {
                        Err(e)
                    };
                }
                info.si_pid() != 0
            };
            if !exited {
                return Ok(None);
            }
            self.group.terminate(&mut self.child);
            return self.child.wait().map(Some);
        }
        let exit = self.child.try_wait()?;
        #[cfg(windows)]
        if self.watcher.is_some() && exit.is_some() {
            // The job handle still identifies this exact process tree.
            self.group.terminate(&mut self.child);
        }
        Ok(exit)
    }

    fn line(&mut self, stderr: bool, text: String, whole: bool, sink: &Sink) -> bool {
        let step = self.step;
        if self.exit.is_some() {
            self.deadline = Instant::now() + Duration::from_secs(2);
        }
        let event = |busy| Event::Activity { step, busy };
        let mut ended = false;
        if whole && let Some(w) = &mut self.watcher {
            // An end marker also matching a broad begins pattern is still an
            // end. Repeated begin/end messages do not create extra cycles.
            if w.ends.is_match(&text) {
                ended = w.busy;
            } else if !w.busy && w.begins.is_match(&text) {
                w.busy = true;
                if !sink.send(event(true)) {
                    return false;
                }
            }
        }
        if !sink.send(Event::Line { step, stderr, text }) {
            return false;
        }
        if ended && let Some(w) = &mut self.watcher {
            w.busy = false;
            w.ready = true;
            return sink.send(event(false));
        }
        true
    }

    fn terminate(&mut self) {
        if self.exit.is_none() {
            self.group.terminate(&mut self.child);
            self.exit = self.child.wait().ok();
        }
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.terminate();
    }
}

fn execute(
    plan: Plan,
    keep_going: bool,
    json: bool,
    stop: &AtomicBool,
    sink: &Sink,
) -> Result<bool, String> {
    // Validate every expression before starting any dependency, including
    // when a caller constructs a Plan without going through the catalog.
    let mut watchers = plan
        .steps
        .iter()
        .map(|s| {
            s.background
                .as_ref()
                .map(Watcher::new)
                .transpose()
                .map_err(|e| format!("{} · {e}", s.label))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let (tx, rx) = mpsc::sync_channel(if json { 4 } else { 128 });
    let mut active = Vec::<Process>::new();
    let mut next = 0;
    let mut success = true;
    let mut announced = false;
    let mut check = Instant::now();
    loop {
        if stop.load(Ordering::Acquire) {
            for p in &mut active {
                p.terminate();
                sink.send(Event::Exit {
                    step: p.step,
                    code: p.exit.and_then(|s| s.code()),
                });
            }
            return Ok(false);
        }

        let now = Instant::now();
        if now >= check {
            check = now + CHECK;
            let mut i = 0;
            while i < active.len() {
                let step = active[i].step;
                let spec = &plan.steps[step];
                let Some(status) = active[i]
                    .poll(now)
                    .map_err(|e| format!("{} · {e}", spec.program.display()))?
                else {
                    let p = &mut active[i];
                    if p.exit.is_none()
                        && let Some(w) = &mut p.watcher
                        && let Some(started) = w.waiting(now.duration_since(p.started))
                        && !sink.send(Event::Waiting { step, started })
                    {
                        return Ok(false);
                    }
                    i += 1;
                    continue;
                };
                let process = active.remove(i);
                if !sink.send(Event::Exit {
                    step,
                    code: status.code(),
                }) {
                    return Ok(false);
                }
                if let Some(w) = &process.watcher {
                    if !w.ready {
                        return Err(format!(
                            "{} exited before becoming ready ({}). The background task did not complete its first build cycle.",
                            spec.label, status
                        ));
                    }
                    if !status.success() {
                        return Ok(false);
                    }
                }
                success &= status.success();
                if !success && !keep_going {
                    return Ok(false);
                }
            }
        }

        // There is only one sequential gate. Once a background step has
        // finished its first cycle, its next rebuild cannot rerun a successor.
        if active
            .iter()
            .all(|p| p.exit.is_none() && p.watcher.as_ref().is_some_and(|w| w.ready))
        {
            if let Some(spec) = plan.steps.get(next) {
                let step = next;
                if !sink.send(Event::Start(step)) || stop.load(Ordering::Acquire) {
                    return Ok(false);
                }
                let process = Process::spawn(step, spec, watchers[step].take(), json, &tx)
                    .map_err(|e| format!("{} · {e}", spec.program.display()))?;
                if process.watcher.as_ref().is_some_and(|w| w.busy)
                    && !sink.send(Event::Activity { step, busy: true })
                {
                    return Ok(false);
                }
                active.push(process);
                next += 1;
            } else if active.is_empty() || !success {
                return Ok(success);
            } else if !announced
                && active
                    .iter()
                    .all(|p| p.watcher.as_ref().is_some_and(|w| !w.busy))
            {
                if !sink.send(Event::Ready) {
                    return Ok(false);
                }
                announced = true;
            }
        }

        match rx.recv_timeout(check.saturating_duration_since(Instant::now())) {
            Ok((step, output)) => {
                // A descendant may hold a pipe open beyond the exit grace
                // period. Never let its late bytes affect a subsequent step.
                let Some(p) = active.iter_mut().find(|p| p.step == step) else {
                    continue;
                };
                match output {
                    Packet::Line {
                        stderr,
                        text,
                        whole,
                    } => {
                        if !p.line(stderr, text, whole, sink) {
                            return Ok(false);
                        }
                    }
                    Packet::Closed => {
                        p.closed += 1;
                        if p.closed == 2 {
                            check = Instant::now();
                        }
                    }
                    Packet::Failure(e) => {
                        return Err(format!("{} · {e}", plan.steps[step].program.display()));
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("Task output disconnected".into());
            }
        }
    }
}

enum Packet {
    Line {
        stderr: bool,
        text: String,
        whole: bool,
    },
    Closed,
    Failure(io::Error),
}

type Output = SyncSender<(usize, Packet)>;

fn reader(
    mut pipe: impl Read + Send + 'static,
    step: usize,
    stderr: bool,
    json: bool,
    tx: Output,
) -> io::Result<()> {
    thread::Builder::new()
        .name("devet-output".into())
        .spawn(move || {
            let mut bytes = [0u8; 8192];
            let mut line = Vec::new();
            let limit = if json { 16 * 1024 * 1024 } else { 64 * 1024 };
            let send = |b: &[u8], whole| {
                if json && std::str::from_utf8(b).is_err() {
                    let _ = tx.send((
                        step,
                        Packet::Failure(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Invalid UTF-8 in JSON output",
                        )),
                    ));
                    return false;
                }
                tx.send((
                    step,
                    Packet::Line {
                        stderr,
                        text: String::from_utf8_lossy(b).into_owned(),
                        whole,
                    },
                ))
                .is_ok()
            };
            let mut cr = false;
            let mut split = false;
            loop {
                match pipe.read(&mut bytes) {
                    Ok(0) => {
                        if !line.is_empty() {
                            send(&line, !split);
                        }
                        let _ = tx.send((step, Packet::Closed));
                        break;
                    }
                    Ok(n) => {
                        for &b in &bytes[..n] {
                            if b == b'\n' && cr {
                                cr = false;
                                continue;
                            }
                            cr = b == b'\r';
                            if !cr && b != b'\n' {
                                // Never apply a readiness regex to a partial
                                // line. A fragment can mimic an anchored marker.
                                if line.len() == limit {
                                    if json {
                                        let _ = tx.send((
                                            step,
                                            Packet::Failure(io::Error::new(
                                                io::ErrorKind::InvalidData,
                                                "JSON record exceeds 16 MiB",
                                            )),
                                        ));
                                        return;
                                    }
                                    if !send(&line, false) {
                                        return;
                                    }
                                    line.clear();
                                    split = true;
                                }
                                line.push(b);
                                continue;
                            }
                            if !send(&line, !split) {
                                return;
                            }
                            line.clear();
                            split = false;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        let _ = tx.send((step, Packet::Failure(e)));
                        break;
                    }
                }
            }
        })?;
    Ok(())
}

#[cfg(windows)]
mod group {
    use super::*;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::JobObjects::*;
    pub struct Group(OwnedHandle);
    impl Group {
        pub fn attach(child: &Child) -> io::Result<Self> {
            // SAFETY: the handle is checked before taking sole ownership. Both
            // handles and the correctly sized limits struct outlive these calls.
            unsafe {
                let raw = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if raw.is_null() {
                    return Err(io::Error::last_os_error());
                }
                let job = OwnedHandle::from_raw_handle(raw);
                let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    raw,
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    std::mem::size_of_val(&limits) as u32,
                ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if AssignProcessToJobObject(raw, child.as_raw_handle()) == 0 {
                    let e = io::Error::last_os_error();
                    // A short-lived tool may exit before its job is assigned.
                    if child_exit(child).is_none() {
                        return Err(e);
                    }
                }
                Ok(Self(job))
            }
        }
        pub fn terminate(&self, child: &mut Child) {
            // SAFETY: the job belongs to this run only and is still live.
            unsafe {
                TerminateJobObject(self.0.as_raw_handle(), 1);
            }
            let _ = child.kill();
        }
    }
    fn child_exit(child: &Child) -> Option<u32> {
        let mut code = 0;
        // SAFETY: Child holds the process handle and code is a writable DWORD.
        let ok = unsafe {
            windows_sys::Win32::System::Threading::GetExitCodeProcess(
                child.as_raw_handle(),
                &mut code,
            )
        };
        (ok != 0 && code != 259).then_some(code)
    }
}
#[cfg(not(windows))]
mod group {
    use super::*;
    pub struct Group;
    impl Group {
        pub fn attach(_child: &Child) -> io::Result<Self> {
            Ok(Self)
        }
        pub fn terminate(&self, child: &mut Child) {
            #[cfg(unix)]
            // SAFETY: process_group(0) made this unreaped child the group leader.
            unsafe {
                libc::killpg(child.id() as i32, libc::SIGKILL);
            }
            let _ = child.kill();
        }
    }
}
