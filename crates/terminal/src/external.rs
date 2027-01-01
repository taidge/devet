//! Choose local terminal directories and launch platform terminals.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Preserve resource order. Resolve the containing directory of a file,
/// including a file symlink, rather than opening the link target's parent.
pub fn folders(resources: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    resources
        .into_iter()
        .filter_map(|path| {
            check_local(&path)?;
            let info = path.metadata().ok()?;
            let dir = if info.is_dir() {
                path.as_path()
            } else if info.is_file() {
                path.parent()?
            } else {
                return None;
            };
            let cwd = dunce::canonicalize(dir).ok()?;
            #[cfg(windows)]
            let key = cwd.to_string_lossy().to_uppercase();
            #[cfg(not(windows))]
            let key = cwd.clone();
            seen.insert(key).then_some(cwd)
        })
        .collect()
}

#[cfg(not(windows))]
fn check_local(path: &Path) -> Option<()> {
    (path.is_absolute() && !path.as_os_str().as_encoded_bytes().starts_with(b"//")).then_some(())
}

#[cfg(windows)]
fn check_local(path: &Path) -> Option<()> {
    use std::os::windows::fs::MetadataExt;
    use std::path::{Component, Prefix};
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, GetDriveTypeW};

    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
        return None;
    };
    if parts.next()? != Component::RootDir {
        return None;
    }
    let drive = [u16::from(letter), 58, 92, 0];
    // SAFETY: drive is a NUL-terminated UTF-16 drive root. Exclude mapped shares.
    if !matches!(unsafe { GetDriveTypeW(drive.as_ptr()) }, 2 | 3 | 5 | 6) {
        return None;
    }
    // Check each prefix before probing deeper. A local junction can otherwise
    // silently redirect a directory lookup to a network share.
    let mut prefix = PathBuf::from(prefix.as_os_str());
    prefix.push(r"\");
    for part in parts {
        if part.as_os_str().as_encoded_bytes().contains(&b':') {
            return None;
        }
        prefix.push(part);
        let info = prefix.symlink_metadata().ok()?;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return None;
        }
    }
    Some(())
}

fn directory(path: &Path) -> io::Result<PathBuf> {
    check_local(path).ok_or_else(|| {
        io::Error::new(
            ErrorKind::InvalidInput,
            "Expected a local absolute terminal directory",
        )
    })?;
    let cwd = dunce::canonicalize(path)?;
    if !cwd.is_dir() {
        return Err(io::Error::new(
            ErrorKind::NotADirectory,
            "Invalid terminal directory",
        ));
    }
    Ok(cwd)
}

#[cfg(not(target_os = "macos"))]
fn same_dir(a: &Path, b: &Path) -> bool {
    a == b || cfg!(windows) && a.as_os_str().eq_ignore_ascii_case(b.as_os_str())
}

fn bare(path: &Path) -> bool {
    path.file_name() == Some(path.as_os_str())
        && !path.as_os_str().as_encoded_bytes().starts_with(b"-")
}

#[cfg(not(target_os = "macos"))]
fn executable(path: &Path, forbidden: &[&Path]) -> bool {
    #[cfg(windows)]
    {
        // Execution aliases (notably wt.exe) can be app reparse points.
        // Do not invoke a batch file, since that would implicitly start cmd.
        let _ = forbidden;
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe") || ext.eq_ignore_ascii_case("com"))
            && path
                .symlink_metadata()
                .is_ok_and(|m| !m.is_dir() && !m.is_symlink())
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        path.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            && (forbidden.is_empty()
                || dunce::canonicalize(path).is_ok_and(|target| {
                    target
                        .parent()
                        .is_some_and(|dir| !forbidden.iter().any(|p| same_dir(dir, p)))
                }))
    }
}

/// Resolve the program before assigning a working directory. Never let a
/// relative PATH component or an alias of the destination supply a binary.
#[cfg(not(target_os = "macos"))]
fn binary(name: &Path, path: &OsStr, forbidden: &[&Path]) -> io::Result<PathBuf> {
    let missing = || {
        io::Error::new(
            ErrorKind::NotFound,
            "External terminal executable not found",
        )
    };
    if !name.is_absolute() && !bare(name) {
        return Err(missing());
    }
    #[cfg(windows)]
    let with_extension = name.with_extension("exe");
    #[cfg(windows)]
    let name = if name.extension().is_none() {
        with_extension.as_path()
    } else {
        name
    };
    let leaf = name.file_name().ok_or_else(missing)?;
    #[cfg(windows)]
    if leaf
        .as_encoded_bytes()
        .iter()
        .any(|&c| matches!(c, b':' | b'"'))
    {
        return Err(missing());
    }
    if name.is_absolute() {
        let parent = directory(name.parent().ok_or_else(missing)?)?;
        let program = parent.join(leaf);
        return executable(&program, &[])
            .then_some(program)
            .ok_or_else(missing);
    }
    for dir in std::env::split_paths(path) {
        let Ok(dir) = directory(&dir) else { continue };
        if forbidden.iter().any(|p| same_dir(&dir, p)) {
            continue;
        }
        let program = dir.join(leaf);
        if executable(&program, forbidden) {
            return Ok(program);
        }
    }
    Err(missing())
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn linux_defaults(debian: bool, session: &str, color: String, term: String) -> Vec<String> {
    let mut names = Vec::new();
    if debian {
        names.push("x-terminal-emulator".into());
    }
    match session {
        "gnome" | "gnome-classic" => names.push("gnome-terminal".into()),
        "kde-plasma" => names.push("konsole".into()),
        _ => {}
    }
    // TERM and COLORTERM are often capabilities, not executable names.
    names.extend([color, term].into_iter().filter(|s| bare(Path::new(s))));
    names.push("xterm".into());
    names
}

#[cfg(not(target_os = "macos"))]
fn resolve(configured: Option<String>, cwd: &Path) -> io::Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let current = std::env::current_dir().and_then(|dir| directory(&dir)).ok();
    let mut forbidden = vec![cwd];
    if let Some(dir) = &current {
        forbidden.push(dir.as_path());
    }
    if let Some(name) = configured {
        return binary(Path::new(&name), &path, &forbidden);
    }
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot")
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| r"C:\Windows".into());
        let system = if cfg!(target_pointer_width = "32")
            && std::env::var_os("PROCESSOR_ARCHITEW6432").is_some()
        {
            "Sysnative"
        } else {
            "System32"
        };
        binary(
            &PathBuf::from(root).join(system).join("cmd.exe"),
            &path,
            &forbidden,
        )
    }
    #[cfg(not(windows))]
    {
        let names = linux_defaults(
            Path::new("/etc/debian_version").is_file(),
            &std::env::var("DESKTOP_SESSION").unwrap_or_default(),
            std::env::var("COLORTERM").unwrap_or_default(),
            std::env::var("TERM").unwrap_or_default(),
        );
        names
            .into_iter()
            .find_map(|name| binary(Path::new(&name), &path, &forbidden).ok())
            .ok_or_else(|| io::Error::new(ErrorKind::NotFound, "No external terminal was found"))
    }
}

#[cfg(target_os = "macos")]
fn resolve(configured: Option<String>, _: &Path) -> io::Result<PathBuf> {
    let app = PathBuf::from(configured.unwrap_or_else(|| "Terminal.app".into()));
    if bare(&app) || check_local(&app).is_some() {
        Ok(app)
    } else {
        Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Expected an application name or absolute path",
        ))
    }
}

fn private_env(name: &OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let name = name.to_ascii_uppercase();
    if ["DEVET_", "ELECTRON_", "GDK_PIXBUF_", "SNAP_"]
        .iter()
        .any(|p| name.starts_with(*p))
        || name == "SNAP"
    {
        return true;
    }
    name.strip_prefix("VSCODE_").is_some_and(|rest| {
        ![
            "PORTABLE",
            "SHELL_LOGIN",
            "ENV_REPLACE",
            "ENV_APPEND",
            "ENV_PREPEND",
        ]
        .iter()
        .any(|keep| rest.starts_with(*keep))
    })
}

#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WindowsLauncher {
    Console,
    Wt,
    Cmder,
}

#[cfg(any(windows, test))]
fn windows_command(program: &Path, cwd: &Path) -> (WindowsLauncher, Command) {
    let mut command = Command::new(program);
    let stem = program.file_stem().unwrap_or_default();
    let launcher = if stem.eq_ignore_ascii_case("cmder") {
        command.arg(cwd);
        WindowsLauncher::Cmder
    } else {
        command.current_dir(cwd);
        if stem.eq_ignore_ascii_case("wt") {
            command.args(["-d", "."]);
            WindowsLauncher::Wt
        } else {
            WindowsLauncher::Console
        }
    };
    (launcher, command)
}

#[cfg(any(target_os = "macos", test))]
fn mac_command(app: &Path, cwd: &Path) -> Command {
    let mut command = Command::new("/usr/bin/open");
    command.arg("-a").arg(app).arg(cwd).current_dir(cwd);
    command
}

#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn linux_command(program: &Path, cwd: &Path) -> Command {
    let mut command = Command::new(program);
    command.current_dir(cwd);
    if program
        .file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("ghostty"))
    {
        let mut arg = std::ffi::OsString::from("--working-directory=");
        arg.push(cwd);
        command.arg(arg);
    }
    command
}

/// Launch a trusted user setting (never a workspace-provided program).
/// Paths and arguments are passed directly, without invoking a shell.
pub fn launch(configured: Option<String>, cwd: &Path) -> io::Result<()> {
    let cwd = directory(cwd)?;
    let configured = configured.filter(|s| !s.is_empty());
    if configured
        .as_ref()
        .is_some_and(|name| name.chars().any(char::is_control))
    {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Invalid terminal executable name",
        ));
    }
    let program = resolve(configured, &cwd)?;
    #[cfg(windows)]
    let mut command = {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let (kind, mut command) = windows_command(&program, &cwd);
        if kind == WindowsLauncher::Console {
            return console::launch(&program, &cwd);
        }
        command.creation_flags(CREATE_NO_WINDOW);
        command
    };
    #[cfg(target_os = "macos")]
    let mut command = mac_command(&program, &cwd);
    #[cfg(all(unix, not(target_os = "macos")))]
    let mut command = linux_command(&program, &cwd);
    for (name, _) in std::env::vars_os() {
        if private_env(&name) {
            command.env_remove(name);
        }
    }
    #[cfg(windows)]
    return command.spawn().map(drop);
    #[cfg(unix)]
    {
        // Allocate the waiter before spawning the child. Even a failed thread
        // allocation must not leave a process without someone to reap it.
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("external-terminal".into())
            .spawn(move || match command.spawn() {
                Ok(mut child) => {
                    let _ = tx.send(Ok(()));
                    let _ = child.wait();
                }
                Err(error) => {
                    let _ = tx.send(Err(error));
                }
            })?;
        rx.recv()
            .map_err(|_| io::Error::other("External terminal launcher stopped"))?
    }
}

#[cfg(windows)]
mod console;

#[cfg(test)]
mod tests;
