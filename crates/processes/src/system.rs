//! Read-only process snapshots. Only the OS process name is collected.
use super::{Identity, Process};
use std::{collections::HashMap, io};

#[derive(Default)]
struct Sample {
    rows: Vec<Process>,
    // Process and aggregate counters must use the same tick unit.
    total: Option<u64>,
    ticks: HashMap<Identity, u64>,
}

#[derive(Default)]
pub struct Sampler {
    total: Option<u64>,
    ticks: HashMap<Identity, u64>,
}

impl Sampler {
    pub fn sample(&mut self) -> Result<Vec<Process>, String> {
        let sample = platform::sample().map_err(|e| format!("Cannot list processes: {e}"))?;
        Ok(self.update(sample))
    }

    fn update(&mut self, mut sample: Sample) -> Vec<Process> {
        // Normalize to total CPU capacity, idle time included. Do not assign
        // an apparent zero to new processes or to a reset/missing counter.
        if let (Some(now), Some(before)) = (sample.total, self.total)
            && now > before
        {
            let elapsed = u128::from(now - before);
            for row in &mut sample.rows {
                if row.id.started != 0
                    && let Some(&start) = self.ticks.get(&row.id)
                    && let Some(&end) = sample.ticks.get(&row.id)
                    && let Some(used) = end.checked_sub(start)
                {
                    let load = (u128::from(used) * 1000 + elapsed / 2) / elapsed;
                    row.cpu = Some(load.min(1000) as u32);
                }
            }
        }
        self.total = sample.total;
        self.ticks = sample.ticks;
        sample.rows
    }
}

/// Re-query only the chosen PID, without reusing a cached process handle.
pub fn verify(id: Identity) -> Result<(), String> {
    if id.pid == 0 || id.pid == std::process::id() {
        return Err("Cannot attach to PID 0 or the editor itself".into());
    }
    if id.started == 0 {
        return Err("Process start time unavailable. Cannot verify selection.".into());
    }
    match platform::started(id.pid) {
        Ok(0) => Err("Cannot verify process start time".into()),
        Ok(started) if started == id.started => Ok(()),
        Ok(_) => Err("The PID now belongs to another process. Refresh and select again.".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            Err(format!("Process {} has exited", id.pid))
        }
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            Err(format!("Access denied for process {}", id.pid))
        }
        Err(e) => Err(format!("Cannot verify process {}: {e}", id.pid)),
    }
}

pub(super) fn creation(pid: u32) -> Option<u64> {
    platform::started(pid).ok().filter(|&stamp| stamp != 0)
}

#[cfg(windows)]
pub(super) fn terminal_rows() -> io::Result<Vec<Process>> {
    platform::entries()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn terminal_process(pid: u32) -> Option<(Process, u32)> {
    platform::terminal_process(pid).ok()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn terminal_children(pid: u32) -> Vec<u32> {
    platform::children(pid)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_INVALID_PARAMETER, ERROR_NO_MORE_FILES, FILETIME, HANDLE,
            INVALID_HANDLE_VALUE, WAIT_OBJECT_0, WAIT_TIMEOUT,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS},
            Threading::{
                GetProcessTimes, GetSystemTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE, WaitForSingleObject,
            },
        },
    };

    struct Handle(HANDLE);

    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: only successful snapshot/open calls create this owner.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn ticks(time: FILETIME) -> u64 {
        u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime)
    }

    fn system_ticks() -> Option<u64> {
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: the three output slots live through the call. Kernel includes idle.
        (unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } != 0)
            .then(|| ticks(kernel).saturating_add(ticks(user)))
    }

    fn process(pid: u32) -> io::Result<(Handle, u64, u64)> {
        // SAFETY: no input pointers. No VM read, debug or terminate access.
        let raw = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                0,
                pid,
            )
        };
        if raw.is_null() {
            let error = io::Error::last_os_error();
            return Err(
                if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
                    io::ErrorKind::NotFound.into()
                } else {
                    error
                },
            );
        }
        let handle = Handle(raw);
        let mut created = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: the owned handle and four FILETIMEs remain live throughout.
        if unsafe { GetProcessTimes(raw, &mut created, &mut exit, &mut kernel, &mut user) } == 0 {
            return Err(io::Error::last_os_error());
        }
        // An exited process can still have open handles and a valid creation
        // time. Query its signaled state with a zero timeout.
        // SAFETY: handle owns this synchronization-capable process handle.
        match unsafe { WaitForSingleObject(raw, 0) } {
            WAIT_TIMEOUT => Ok((
                handle,
                ticks(created),
                ticks(kernel).saturating_add(ticks(user)),
            )),
            WAIT_OBJECT_0 => Err(io::ErrorKind::NotFound.into()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub(super) fn started(pid: u32) -> io::Result<u64> {
        process(pid).map(|(_, stamp, _)| stamp)
    }

    // A terminal refresh needs only the process tree. Don't open unrelated
    // handles or query CPU and working sets when enumerating its branches.
    pub(super) fn entries() -> io::Result<Vec<Process>> {
        // SAFETY: this requests process entries only, with no input buffers.
        let raw = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if raw == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        let snapshot = Handle(raw);
        let mut rows = Vec::new();
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: entry has the required size and snapshot remains open.
        let mut more = unsafe { Process32FirstW(snapshot.0, &mut entry) };
        while more != 0 {
            let pid = entry.th32ProcessID;
            if pid != 0 {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                rows.push(Process {
                    id: Identity { pid, started: 0 },
                    parent: entry.th32ParentProcessID,
                    name: String::from_utf16_lossy(&entry.szExeFile[..end]),
                    ..Process::default()
                });
            }
            // SAFETY: same initialized entry and live snapshot as above.
            more = unsafe { Process32NextW(snapshot.0, &mut entry) };
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_NO_MORE_FILES as i32) {
            return Err(error);
        }
        Ok(rows)
    }

    pub(super) fn sample() -> io::Result<Sample> {
        let mut sample = Sample {
            total: system_ticks(),
            rows: entries()?,
            ..Sample::default()
        };
        sample.rows.retain_mut(|row| match process(row.id.pid) {
            Ok((handle, started, time)) => {
                row.id.started = started;
                sample.ticks.insert(row.id, time);
                let size = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
                let mut counters = PROCESS_MEMORY_COUNTERS {
                    cb: size,
                    ..Default::default()
                };
                // SAFETY: the buffer matches cb and the handle is still owned.
                if unsafe { K32GetProcessMemoryInfo(handle.0, &mut counters, size) } != 0 {
                    row.memory = Some(counters.WorkingSetSize as u64);
                }
                true
            }
            // Preserve the snapshot name and parent for protected processes.
            Err(e) => e.kind() != io::ErrorKind::NotFound,
        });
        Ok(sample)
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::{
        fs,
        io::{BufRead, BufReader},
    };

    fn system_ticks() -> Option<u64> {
        let mut line = String::new();
        BufReader::new(fs::File::open("/proc/stat").ok()?)
            .read_line(&mut line)
            .ok()?;
        let mut fields = line.split_ascii_whitespace();
        if fields.next()? != "cpu" {
            return None;
        }
        // user through steal. The next two guest totals are already in user/nice.
        fields
            .take(8)
            .try_fold(0u64, |sum, n| sum.checked_add(n.parse().ok()?))
    }

    fn stat(pid: u32, text: &str, page_size: Option<u64>) -> io::Result<(Process, u64, u32)> {
        // comm is enclosed in parentheses but may itself contain ')' or spaces.
        let (head, rest) = text.rsplit_once(')').ok_or(io::ErrorKind::InvalidData)?;
        let (_, name) = head.split_once('(').ok_or(io::ErrorKind::InvalidData)?;
        let mut fields = rest.split_ascii_whitespace();
        let invalid = io::ErrorKind::InvalidData;
        if matches!(fields.next().ok_or(invalid)?, "Z" | "X" | "x") {
            return Err(io::ErrorKind::NotFound.into());
        }
        let parent = fields.next().and_then(|f| f.parse().ok()).ok_or(invalid)?;
        let group = fields.next().and_then(|f| f.parse().ok()).ok_or(invalid)?;
        let mut number = |skip| {
            fields
                .nth(skip)
                .and_then(|f| f.parse::<u64>().ok())
                .ok_or(invalid)
        };
        let user = number(8)?; // field 14
        let kernel = number(0)?; // 15
        let started = number(6)?; // 22
        let memory = number(1)
            .ok()
            .and_then(|pages| pages.checked_mul(page_size?)); // 24
        Ok((
            Process {
                id: Identity { pid, started },
                parent,
                name: name.replace(char::is_control, "�"),
                memory,
                cpu: None,
            },
            user.saturating_add(kernel),
            group,
        ))
    }

    fn process(pid: u32, page_size: Option<u64>) -> io::Result<(Process, u64, u32)> {
        let data = fs::read(format!("/proc/{pid}/stat"))?;
        stat(pid, &String::from_utf8_lossy(&data), page_size)
    }

    pub(super) fn started(pid: u32) -> io::Result<u64> {
        process(pid, None).map(|(row, _, _)| row.id.started)
    }

    pub(super) fn terminal_process(pid: u32) -> io::Result<(Process, u32)> {
        process(pid, None).map(|(row, _, group)| (row, group))
    }

    pub(super) fn children(pid: u32) -> Vec<u32> {
        fs::read_to_string(format!("/proc/{pid}/task/{pid}/children"))
            .unwrap_or_default()
            .split_ascii_whitespace()
            .filter_map(|s| s.parse().ok())
            .take(256)
            .collect()
    }

    pub(super) fn sample() -> io::Result<Sample> {
        let mut sample = Sample {
            total: system_ticks(),
            ..Sample::default()
        };
        // SAFETY: sysconf accepts this page-size selector without pointers.
        let page_size = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) })
            .ok()
            .filter(|&n| n > 0);
        for entry in fs::read_dir("/proc")?.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            if pid != 0
                && let Ok((row, time, _)) = process(pid, page_size)
            {
                sample.ticks.insert(row.id, time);
                sample.rows.push(row);
            }
        }
        Ok(sample)
    }

    #[test]
    fn stat_handles_embedded_parentheses_and_uses_resident_pages() {
        let input = "42 (a ) b) S 4 27 0 0 0 0 0 0 0 0 13 2 0 0 0 0 0 0 1234 0 5";
        let (row, ticks, group) = stat(42, input, Some(4096)).unwrap();
        assert_eq!(group, 27);
        assert_eq!(
            (row.name.as_str(), row.parent, row.id.started),
            ("a ) b", 4, 1234)
        );
        assert_eq!((ticks, row.memory), (15, Some(20480)));
        assert!(stat(42, "42 (zombie) Z 4", None).is_err());
    }
}

#[cfg(all(unix, not(target_os = "linux")))]
mod platform {
    use super::*;
    use std::{path::Path, process::Command};

    #[cfg(target_os = "macos")]
    fn info(pid: u32) -> io::Result<(libc::proc_bsdinfo, u64)> {
        let pid = i32::try_from(pid).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::zeroed();
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: proc_pidinfo writes the requested BSD info into a full-sized
        // slot. Only read it after the exact byte count has been returned.
        let n = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                size,
            )
        };
        if n != size {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: the entire slot was initialized by proc_pidinfo.
        let info = unsafe { info.assume_init() };
        if info.pbi_pid != pid as u32 || info.pbi_status == 5 {
            // Darwin SZOMB
            return Err(io::ErrorKind::NotFound.into());
        }
        let started = info
            .pbi_start_tvsec
            .checked_mul(1_000_000)
            .and_then(|s| s.checked_add(info.pbi_start_tvusec))
            .ok_or(io::ErrorKind::InvalidData)?;
        Ok((info, started))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn started(pid: u32) -> io::Result<u64> {
        info(pid).map(|(_, started)| started)
    }

    #[cfg(target_os = "macos")]
    pub(super) fn terminal_process(pid: u32) -> io::Result<(Process, u32)> {
        let (info, started) = info(pid)?;
        let name = info
            .pbi_comm
            .iter()
            .copied()
            .take_while(|&c| c != 0)
            .map(|c| c as u8)
            .collect::<Vec<_>>();
        Ok((
            Process {
                id: Identity { pid, started },
                parent: info.pbi_ppid,
                name: String::from_utf8_lossy(&name).into_owned(),
                ..Process::default()
            },
            info.pbi_pgid,
        ))
    }

    #[cfg(target_os = "macos")]
    pub(super) fn children(pid: u32) -> Vec<u32> {
        let Ok(pid) = i32::try_from(pid) else {
            return Vec::new();
        };
        let mut children = [0i32; 256];
        let size = std::mem::size_of_val(&children) as i32;
        // SAFETY: the byte count matches the output buffer. Its entire
        // contents start at zero, so unused slots cannot yield valid PIDs.
        if unsafe { libc::proc_listchildpids(pid, children.as_mut_ptr().cast(), size) } <= 0 {
            return Vec::new();
        }
        children
            .into_iter()
            .filter(|&id| id > 0)
            .map(|id| id as u32)
            .collect()
    }

    #[cfg(not(target_os = "macos"))]
    pub(super) fn started(_: u32) -> io::Result<u64> {
        // A formatted ps start time is too coarse to verify PID reuse.
        Err(io::ErrorKind::Unsupported.into())
    }

    fn parse(line: &str) -> Option<Process> {
        let (pid, line) = line.trim_start().split_once(char::is_whitespace)?;
        let (parent, line) = line.trim_start().split_once(char::is_whitespace)?;
        let (rss, comm) = line.trim_start().split_once(char::is_whitespace)?;
        let pid = pid.parse::<u32>().ok().filter(|&p| p != 0)?;
        let name = Path::new(comm.trim())
            .file_name()?
            .to_string_lossy()
            .into_owned();
        Some(Process {
            id: Identity {
                pid,
                started: started(pid).unwrap_or_default(),
            },
            parent: parent.parse().ok()?,
            name,
            memory: rss.parse::<u64>().ok()?.checked_mul(1024),
            cpu: None,
        })
    }

    pub(super) fn sample() -> io::Result<Sample> {
        // comm only, never args/command. ps CPU averages are not interval loads.
        let output = Command::new("/bin/ps")
            .args(["-ax", "-o", "pid=,ppid=,rss=,comm="])
            .env("LC_ALL", "C")
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other("ps failed"));
        }
        Ok(Sample {
            rows: String::from_utf8_lossy(&output.stdout)
                .lines()
                .filter_map(parse)
                .collect(),
            ..Sample::default()
        })
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    use super::*;
    pub(super) fn started(_: u32) -> io::Result<u64> {
        Err(io::ErrorKind::Unsupported.into())
    }
    pub(super) fn sample() -> io::Result<Sample> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_is_a_delta_for_the_same_identity_and_current_sample_only() {
        let mut sampler = Sampler::default();
        let mut load = |stamp, total, time| {
            let id = Identity {
                pid: 42,
                started: stamp,
            };
            sampler.update(Sample {
                rows: vec![Process {
                    id,
                    ..Process::default()
                }],
                total: Some(total),
                ticks: HashMap::from([(id, time)]),
            })[0]
                .cpu
        };
        assert_eq!(load(1, 100, 20), None);
        assert_eq!(load(1, 300, 45), Some(125));
        assert_eq!(load(1, 300, 46), None);
        assert_eq!(load(1, 400, 46), Some(0));
        assert_eq!(load(2, 500, 50), None);
        assert_eq!(load(2, 600, 40), None);
        assert_eq!(load(2, 601, 45), Some(1000));
        assert_eq!(load(0, 700, 46), None);
        assert_eq!(load(0, 800, 47), None);
    }

    #[test]
    fn verification_rejects_invalid_or_self_ids_before_lookup() {
        for pid in [0, std::process::id()] {
            assert!(verify(Identity { pid, started: 1 }).is_err());
        }
        assert!(
            verify(Identity {
                pid: 42,
                started: 0
            })
            .is_err()
        );
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn controlled_child_lifecycle() {
        use std::{
            io::Read,
            process::{Command, Stdio},
        };
        const CHILD: &str = "DEVET_SAMPLER_TEST_WORKER";
        if std::env::var_os(CHILD).is_some() {
            // The parent owns the only input writer. Closing it releases this
            // test binary even if an assertion in the parent fails.
            let _ = std::io::stdin().read(&mut [0; 1]);
            return;
        }
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "system::tests::controlled_child_lifecycle"])
            .env(CHILD, "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().unwrap();
        let pid = child.id();
        let mut sampler = Sampler::default();
        let mut lookup = || {
            sampler
                .sample()
                .unwrap()
                .into_iter()
                .find(|p| p.id.pid == pid)
                .unwrap()
        };
        let first = lookup();
        assert_eq!(first.parent, std::process::id());
        assert_ne!(first.id.started, 0);
        assert!(!first.name.is_empty() && !first.name.contains("--exact"));
        assert_eq!(first.cpu, None);
        let root = crate::terminal::identify(pid).unwrap();
        assert_eq!(root, first.id);
        let stale = Identity {
            started: root.started + 1,
            ..root
        };
        let batch = crate::terminal::query(&[(root, None), (stale, None), (root, None)]);
        assert_eq!(batch.len(), 3);
        assert_eq!(batch[0], batch[2]);
        assert_eq!(batch[1], None);
        let active = batch[0].as_ref().unwrap();
        assert_eq!(active.pid, Some(pid));
        assert!(
            active
                .name
                .as_deref()
                .is_some_and(|name| !name.contains("--exact"))
        );
        assert!(!active.has_children);
        verify(first.id).unwrap();
        assert!(
            verify(Identity {
                started: first.id.started + 1,
                ..first.id
            })
            .is_err()
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
        let second = lookup();
        assert_eq!(second.id, first.id);
        assert!(second.memory.is_some_and(|bytes| bytes > 0));
        #[cfg(any(windows, target_os = "linux"))]
        assert!(second.cpu.is_some_and(|n| n <= 1000));
        drop(child.stdin.take());
        assert!(child.wait().unwrap().success());
        assert!(verify(first.id).is_err());
        assert_eq!(crate::terminal::query(&[(root, None)]), [None]);
    }
}
