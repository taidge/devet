//! A launcher can have null or redirected stdio. Give the new interactive
//! console its own handles, without STARTF_USESTDHANDLES or handle inheritance.
use super::private_env;
use std::ffi::{OsStr, OsString};
use std::io::{self, ErrorKind};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::Path;
use std::ptr::null;
use windows_sys::Win32::System::Threading::{
    CREATE_NEW_CONSOLE, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, PROCESS_INFORMATION,
    STARTUPINFOW,
};

fn terminated(value: &OsStr) -> io::Result<Vec<u16>> {
    let mut units: Vec<_> = value.encode_wide().collect();
    if units.contains(&0) {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "Embedded NUL in terminal launch",
        ));
    }
    units.push(0);
    Ok(units)
}

fn environment(vars: impl Iterator<Item = (OsString, OsString)>) -> io::Result<Vec<u16>> {
    let mut entries: Vec<_> = vars.filter(|(name, _)| !private_env(name)).collect();
    entries.sort_by_cached_key(|(name, _)| {
        name.to_string_lossy()
            .to_uppercase()
            .encode_utf16()
            .collect::<Vec<_>>()
    });
    let mut result = Vec::new();
    for (mut name, value) in entries {
        name.push("=");
        name.push(value);
        result.extend(terminated(&name)?);
    }
    if result.is_empty() {
        result.push(0);
    }
    result.push(0);
    Ok(result)
}

pub(super) fn launch(program: &Path, cwd: &Path) -> io::Result<()> {
    // A validated executable is a single argv[0], with no user arguments.
    let application = terminated(program.as_os_str())?;
    let mut line = OsString::from("\"");
    line.push(program);
    line.push("\"");
    let mut line = terminated(&line)?;
    let cwd = terminated(cwd.as_os_str())?;
    let vars = environment(std::env::vars_os())?;
    let startup = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut handles = PROCESS_INFORMATION::default();
    // SAFETY: All wide strings are terminated, the command line is writable,
    // the environment is double-NUL terminated and all buffers live through
    // the call. Windows fills the two handles on success only.
    let ok = unsafe {
        CreateProcessW(
            application.as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NEW_CONSOLE | CREATE_UNICODE_ENVIRONMENT,
            vars.as_ptr().cast(),
            cwd.as_ptr(),
            &startup,
            &mut handles,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The two owned handles from CreateProcessW must each be closed
    // exactly once. Windows reaps the process independently of the editor.
    unsafe {
        drop(OwnedHandle::from_raw_handle(handles.hThread));
        drop(OwnedHandle::from_raw_handle(handles.hProcess));
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn console_environment_is_sanitized_sorted_and_terminated() {
    let vars = [
        ("Z", "last"),
        ("DEVET_TEMP", "private"),
        ("a", "中=a"),
        ("ELECTRON_RUN_AS_NODE", "1"),
    ];
    let vars = vars
        .into_iter()
        .map(|(name, value)| (name.into(), value.into()));
    assert_eq!(
        environment(vars).unwrap(),
        "a=中=a\0Z=last\0\0".encode_utf16().collect::<Vec<_>>()
    );
    assert_eq!(environment(std::iter::empty()).unwrap(), [0, 0]);
    assert!(environment(std::iter::once(("x".into(), "a\0b".into()))).is_err());
}
