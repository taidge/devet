//! Batch foreground process observation for editor-owned PTYs.
use super::{Identity, Process, system};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Foreground {
    /// Name of the running program, without a Windows .exe suffix.
    pub name: Option<String>,
    pub pid: Option<u32>,
    pub has_children: bool,
}

pub fn identify(pid: u32) -> Option<Identity> {
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    Some(Identity {
        pid,
        started: system::creation(pid)?,
    })
}

/// Entries correspond to roots in order. On Unix the second component is
/// the PTY foreground process group. None in the result means unreadable.
pub fn query(roots: &[(Identity, Option<u32>)]) -> Vec<Option<Foreground>> {
    if roots.is_empty() {
        return Vec::new();
    }
    #[cfg(windows)]
    {
        use std::time::{SystemTime, UNIX_EPOCH};
        // Reject a PID that was reused between Toolhelp enumeration and
        // opening its handle. New arrivals are eligible on the next poll.
        let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
            return vec![None; roots.len()];
        };
        let cutoff = 116_444_736_000_000_000u128 + now.as_nanos() / 100;
        let Ok(rows) = system::terminal_rows() else {
            return vec![None; roots.len()];
        };
        windows_batch(&rows, roots, |pid| {
            system::creation(pid).filter(|&stamp| u128::from(stamp) <= cutoff)
        })
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    {
        unix_batch(roots, system::terminal_process, system::terminal_children)
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    {
        vec![None; roots.len()]
    }
}

const MAX_DEPTH: usize = 64;

fn foreground(pid: u32, name: &str, has_children: bool) -> Foreground {
    let name = name
        .trim()
        .chars()
        .filter(|&c| {
            !c.is_control()
                && !matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' |
            '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
        })
        .take(128)
        .collect::<String>();
    Foreground {
        name: (!name.trim().is_empty()).then_some(name),
        pid: Some(pid),
        has_children,
    }
}

#[cfg(any(windows, test))]
fn stem(name: &str) -> &str {
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    if let Some((stem, ext)) = name.rsplit_once('.')
        && ext.eq_ignore_ascii_case("exe")
    {
        stem
    } else {
        name
    }
}

#[cfg(any(windows, test))]
fn shell(name: &str) -> bool {
    matches!(
        stem(name).to_ascii_lowercase().as_str(),
        "cmd"
            | "powershell"
            | "pwsh"
            | "bash"
            | "git-cmd"
            | "git-bash"
            | "wsl"
            | "ubuntu"
            | "ubuntu1804"
            | "kali"
            | "debian"
            | "opensuse-42"
            | "sles-12"
            | "julia"
            | "nu"
            | "node"
            | "xonsh"
            | "sh"
            | "zsh"
            | "fish"
    )
}

#[cfg(any(windows, test))]
fn console(name: &str) -> bool {
    let name = stem(name);
    name.eq_ignore_ascii_case("conhost") || name.eq_ignore_ascii_case("openconsole")
}

#[cfg(any(windows, test))]
fn helper(name: &str) -> bool {
    let name = stem(name);
    console(name)
        || [
            "winpty-agent",
            "conpty-agent",
            "wslhost",
            "wslrelay",
            "WindowsTerminal",
        ]
        .iter()
        .any(|helper| name.eq_ignore_ascii_case(helper))
}

#[cfg(any(windows, test))]
fn windows_batch(
    rows: &[Process],
    roots: &[(Identity, Option<u32>)],
    mut lookup: impl FnMut(u32) -> Option<u64>,
) -> Vec<Option<Foreground>> {
    let mut processes = HashMap::with_capacity(rows.len());
    let mut children = HashMap::<u32, Vec<&Process>>::new();
    for row in rows {
        if row.id.pid != 0 {
            processes.insert(row.id.pid, row);
            children.entry(row.parent).or_default().push(row);
        }
    }
    let mut cache = HashMap::new();
    let mut stamp = |pid| {
        *cache
            .entry(pid)
            .or_insert_with(|| lookup(pid).filter(|&t| t > 0))
    };
    roots
        .iter()
        .map(|&(root, _)| {
            let mut current = *processes.get(&root.pid)?;
            let mut parent_stamp = stamp(root.pid)?;
            if parent_stamp != root.started {
                return None;
            }
            let mut seen = HashSet::from([root.pid]);
            let mut has_children = false;
            for _ in 0..MAX_DEPTH {
                let Some(direct) = children.get(&current.id.pid) else {
                    break;
                };
                let descend = shell(&current.name);
                let mut best = None;
                let mut newest = 0;
                for &child in direct {
                    let pid = child.id.pid;
                    if seen.contains(&pid) || helper(&child.name) {
                        continue;
                    }
                    let Some(born) = stamp(pid).filter(|&t| t >= parent_stamp) else {
                        continue;
                    };
                    has_children = true;
                    // An application can own many workers; it, not one of
                    // those workers, is the program visible to the terminal.
                    if !descend {
                        break;
                    }
                    // A separate console has its own host. Check all children
                    // rather than depending on Toolhelp's enumeration order.
                    if born <= newest
                        || children.get(&pid).is_some_and(|list| {
                            list.iter().any(|app| {
                                console(&app.name) && stamp(app.id.pid).is_some_and(|t| t >= born)
                            })
                        })
                    {
                        continue;
                    }
                    best = Some(child);
                    newest = born;
                }
                let Some(next) = best else {
                    break;
                };
                seen.insert(next.id.pid);
                current = next;
                parent_stamp = newest;
                if !shell(&current.name) {
                    break;
                }
            }
            Some(foreground(
                current.id.pid,
                stem(&current.name),
                has_children,
            ))
        })
        .collect()
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn unix_batch(
    roots: &[(Identity, Option<u32>)],
    mut lookup: impl FnMut(u32) -> Option<(Process, u32)>,
    mut children: impl FnMut(u32) -> Vec<u32>,
) -> Vec<Option<Foreground>> {
    let mut cache = HashMap::new();
    let mut read = |pid| {
        cache
            .entry(pid)
            .or_insert_with(|| {
                lookup(pid).filter(|(row, _)| row.id.pid == pid && row.id.started != 0)
            })
            .clone()
    };
    roots
        .iter()
        .map(|&(root, group)| {
            if root.pid == 0 || root.started == 0 {
                return None;
            }
            let (shell, _) = read(root.pid)?;
            if shell.id != root {
                return None;
            }
            // A job can exit or change group between tcgetpgrp and this poll.
            // Only accept a live leader whose ancestry still reaches this PTY.
            if let Some(group) = group.filter(|&pid| pid != 0 && pid != root.pid)
                && let Some((leader, active)) = read(group)
                && group == active
            {
                let mut seen = HashSet::from([group]);
                let mut parent = leader.parent;
                let mut born = leader.id.started;
                for _ in 0..MAX_DEPTH {
                    if born < root.started || parent == 0 || !seen.insert(parent) {
                        break;
                    }
                    if parent == root.pid {
                        return Some(foreground(group, &leader.name, true));
                    }
                    let Some((row, _)) = read(parent) else {
                        break;
                    };
                    if row.id.started > born {
                        break;
                    }
                    parent = row.parent;
                    born = row.id.started;
                }
            }
            // Background jobs count as children but don't supply the title.
            let has_children = children(root.pid).into_iter().any(|pid| {
                pid != 0
                    && pid != root.pid
                    && read(pid).is_some_and(|(row, _)| {
                        row.parent == root.pid && row.id.started >= root.started
                    })
            });
            Some(foreground(root.pid, &shell.name, has_children))
        })
        .collect()
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;
