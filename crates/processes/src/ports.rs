//! A local TCP listener is identified twice: at review and at execution.
//! A port in terminal output is only a suggestion, never authority to stop a PID.
use super::{Identity, system, verify};
use std::collections::BTreeSet;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub id: Identity,
    pub name: String,
}

fn owner(port: u16) -> Result<u32, String> {
    let owners = platform::owners(port)
        .map_err(|e| format!("Cannot identify listener on TCP {port}: {e}"))?;
    if owners.len() > 1 {
        return Err(format!(
            "Multiple processes listen on TCP {port}. Select the process manually."
        ));
    }
    let pid = owners
        .into_iter()
        .next()
        .ok_or_else(|| format!("No local TCP listener on port {port}"))?;
    if pid <= 1 || pid == std::process::id() || (cfg!(windows) && pid == 4) {
        return Err("Cannot stop the editor or a system process".into());
    }
    Ok(pid)
}

pub fn inspect(port: u16) -> Result<Listener, String> {
    let pid = owner(port)?;
    let id = Identity {
        pid,
        started: system::creation(pid).ok_or("Cannot verify listener start time")?,
    };
    #[cfg(windows)]
    let row = system::terminal_rows()
        .ok()
        .and_then(|rows| rows.into_iter().find(|p| p.id.pid == pid));
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let row = system::terminal_process(pid).map(|(p, _)| p);
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    let row: Option<super::Process> = None;
    let name = row.ok_or("Cannot identify listener executable")?.name;
    if name.trim().is_empty() || name.chars().any(char::is_control) || owner(port)? != pid {
        return Err("Cannot verify listener identity".into());
    }
    verify(id)?;
    Ok(Listener { port, id, name })
}

/// Only call after a user has reviewed the listener and approved stopping it.
pub fn stop(approved: &Listener) -> Result<(), String> {
    if inspect(approved.port)? != *approved {
        return Err("The listener changed. Review the port again.".into());
    }
    platform::stop(approved)
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::{
        io,
        mem::{offset_of, size_of},
    };
    use windows_sys::Win32::{
        Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER},
        NetworkManagement::IpHelper::{
            GetExtendedTcpTable, MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID,
            TCP_TABLE_OWNER_PID_LISTENER,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
        System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess},
    };

    pub(super) fn owners(port: u16) -> io::Result<BTreeSet<u32>> {
        let mut owners = BTreeSet::new();
        for (family, stride, local, pid) in [
            (
                AF_INET,
                size_of::<MIB_TCPROW_OWNER_PID>(),
                offset_of!(MIB_TCPROW_OWNER_PID, dwLocalPort),
                offset_of!(MIB_TCPROW_OWNER_PID, dwOwningPid),
            ),
            (
                AF_INET6,
                size_of::<MIB_TCP6ROW_OWNER_PID>(),
                offset_of!(MIB_TCP6ROW_OWNER_PID, dwLocalPort),
                offset_of!(MIB_TCP6ROW_OWNER_PID, dwOwningPid),
            ),
        ] {
            let mut words = vec![0u32; 1024];
            for attempt in 0..4 {
                let mut bytes = (words.len() * 4) as u32;
                // SAFETY: both MIB tables are DWORD-aligned. The supplied byte
                // count exactly describes this initialized, writable allocation.
                let result = unsafe {
                    GetExtendedTcpTable(
                        words.as_mut_ptr().cast(),
                        &mut bytes,
                        0,
                        family.into(),
                        TCP_TABLE_OWNER_PID_LISTENER,
                        0,
                    )
                };
                if result == ERROR_INSUFFICIENT_BUFFER && attempt < 3 && bytes <= 32 * 1024 * 1024 {
                    words.resize((bytes as usize).div_ceil(4), 0);
                    continue;
                }
                if result != 0 {
                    return Err(io::Error::from_raw_os_error(result as i32));
                }
                let count = words[0] as usize;
                let rows = words[1..].chunks_exact(stride / 4);
                if count > rows.len() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                for row in rows.take(count) {
                    if u16::from_be(row[local / 4] as u16) == port {
                        owners.insert(row[pid / 4]);
                    }
                }
                break;
            }
        }
        Ok(owners)
    }

    pub(super) fn stop(listener: &Listener) -> Result<(), String> {
        // SAFETY: only a validated PID is requested. Keeping the handle open
        // pins this process object during the final identity and port checks.
        let handle = unsafe { OpenProcess(PROCESS_TERMINATE, 0, listener.id.pid) };
        if handle.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        let result = (|| {
            verify(listener.id)?;
            if owner(listener.port)? != listener.id.pid {
                return Err("Listener changed before confirmation".into());
            }
            // SAFETY: target is the same live handle, not a newly looked up PID.
            if unsafe { TerminateProcess(handle, 1) } == 0 {
                return Err(io::Error::last_os_error().to_string());
            }
            Ok(())
        })();
        // SAFETY: the successful OpenProcess above transferred ownership.
        unsafe {
            CloseHandle(handle);
        }
        result
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use std::{
        fs, io,
        os::fd::{AsRawFd, FromRawFd, OwnedFd},
    };

    pub(super) fn owners(port: u16) -> io::Result<BTreeSet<u32>> {
        let mut wanted = BTreeSet::new();
        for path in ["/proc/net/tcp", "/proc/net/tcp6"] {
            let table = match fs::read_to_string(path) {
                Err(e) if e.kind() == io::ErrorKind::NotFound && path.ends_with('6') => continue,
                other => other?,
            };
            for line in table.lines().skip(1) {
                let fields: Vec<_> = line.split_ascii_whitespace().take(10).collect();
                if fields.len() == 10
                    && fields[3] == "0A"
                    && fields[1]
                        .rsplit_once(':')
                        .and_then(|(_, p)| u16::from_str_radix(p, 16).ok())
                        == Some(port)
                {
                    wanted.insert(format!("socket:[{}]", fields[9]));
                }
            }
        }
        let mut pids = BTreeSet::new();
        if wanted.is_empty() {
            return Ok(pids);
        }
        let mut found = BTreeSet::new();
        for dir in fs::read_dir("/proc")?.flatten() {
            let Ok(pid) = dir.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(files) = fs::read_dir(dir.path().join("fd")) else {
                continue;
            };
            for file in files.flatten() {
                let Ok(target) = fs::read_link(file.path()) else {
                    continue;
                };
                if let Some(s) = target.to_str()
                    && wanted.contains(s)
                {
                    pids.insert(pid);
                    found.insert(s.to_owned());
                }
            }
        }
        if found != wanted {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        Ok(pids)
    }

    pub(super) fn stop(listener: &Listener) -> Result<(), String> {
        // SAFETY: pidfd_open takes a PID and zero flags, returning an owned fd.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, listener.id.pid, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        // SAFETY: this descriptor was just opened and has no other owner.
        let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        if owner(listener.port)? != listener.id.pid {
            return Err("Listener changed".into());
        }
        verify(listener.id)?;
        // SAFETY: the pidfd pins the process, null requests normal SIGTERM.
        let result = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                fd.as_raw_fd(),
                libc::SIGTERM,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::{io, process::Command};
    pub(super) fn owners(port: u16) -> io::Result<BTreeSet<u32>> {
        let output = Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-t", "-sTCP:LISTEN", &format!("-iTCP:{port}")])
            .output()?;
        if !output.status.success() && !output.stderr.is_empty() {
            return Err(io::Error::other("Cannot list listening sockets"));
        }
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(|line| line.trim().parse::<u32>().map_err(io::Error::other))
            .collect()
    }
    pub(super) fn stop(listener: &Listener) -> Result<(), String> {
        verify(listener.id)?;
        // SAFETY: positive, exact PID after checking its port and creation stamp.
        if unsafe { libc::kill(listener.id.pid as i32, libc::SIGTERM) } != 0 {
            return Err(io::Error::last_os_error().to_string());
        }
        Ok(())
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod platform {
    use super::*;
    pub(super) fn owners(_: u16) -> std::io::Result<BTreeSet<u32>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    pub(super) fn stop(_: &Listener) -> Result<(), String> {
        Err("Unsupported platform".into())
    }
}

#[cfg(all(test, any(windows, target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        process::{Command, Stdio},
    };

    #[test]
    fn listener_fixture() {
        if std::env::var_os("DEVET_PORT_TEST_CHILD").is_none() {
            return;
        }
        let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        println!("test-port={}", socket.local_addr().unwrap().port());
        std::io::stdout().flush().unwrap();
        let mut byte = [0u8];
        let _ = std::io::stdin().read(&mut byte);
        drop(socket);
    }

    #[test]
    fn only_the_reviewed_listener_can_be_stopped() {
        let socket = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let own_port = socket.local_addr().unwrap().port();
        assert!(inspect(own_port).is_err());
        let mut c = Command::new(std::env::current_exe().unwrap());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            c.creation_flags(0x08000000);
        }
        let mut child = c
            .args(["--exact", "ports::tests::listener_fixture", "--nocapture"])
            .env("DEVET_PORT_TEST_CHILD", "1")
            .stdout(Stdio::piped())
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let port = BufReader::new(child.stdout.take().unwrap())
            .lines()
            .map_while(Result::ok)
            .find_map(|s| s.split_once("test-port=")?.1.trim().parse::<u16>().ok())
            .unwrap();
        let listener = inspect(port).unwrap();
        assert_eq!(listener.id.pid, child.id());
        assert!(listener.id.started > 0);
        let mut stale = listener.clone();
        stale.id.started = stale.id.started.wrapping_add(1);
        assert!(stop(&stale).is_err());
        assert!(
            stop(&Listener {
                port: own_port,
                ..listener.clone()
            })
            .is_err()
        );
        assert!(child.try_wait().unwrap().is_none());
        stop(&listener).unwrap();
        let status = child.wait().unwrap();
        assert!(!status.success());
        assert!(stop(&listener).is_err());
    }
}
