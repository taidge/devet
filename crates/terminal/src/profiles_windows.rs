//! Read only the names registered for the current user. Never run wsl.exe
//! during discovery (a launcher may prompt to install or update WSL).
use std::ptr::null_mut;
use windows_sys::Win32::{
    Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS},
    System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_ENUMERATE_SUB_KEYS, KEY_QUERY_VALUE, REG_SZ, RegCloseKey,
        RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW,
    },
};

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        // SAFETY: Key only owns handles returned by successful opens below.
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

impl Key {
    fn open(parent: HKEY, name: &[u16], access: u32) -> Option<Self> {
        if name.last() != Some(&0) {
            return None;
        }
        let mut key = null_mut();
        // SAFETY: The name is NUL terminated, parent is a predefined or
        // still-open key, and key is valid output storage for one handle.
        let status = unsafe { RegOpenKeyExW(parent, name.as_ptr(), 0, access, &mut key) };
        if status == ERROR_SUCCESS && !key.is_null() {
            Some(Self(key))
        } else {
            None
        }
    }

    fn name(&self) -> Option<String> {
        let mut buf = [0u16; 129];
        let mut size = std::mem::size_of_val(&buf) as u32;
        let mut kind = 0;
        // SAFETY: The byte capacity exactly matches the writable u16 buffer.
        // The result is decoded using only the returned bytes, not wcslen.
        let status = unsafe {
            RegQueryValueExW(
                self.0,
                windows_sys::core::w!("DistributionName"),
                null_mut(),
                &mut kind,
                buf.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != ERROR_SUCCESS || kind != REG_SZ {
            return None;
        }
        decode(&buf, size)
    }
}

fn decode(buf: &[u16], size: u32) -> Option<String> {
    if size % 2 != 0 {
        return None;
    }
    let units = buf.get(..size as usize / 2)?;
    let text = units.strip_suffix(&[0])?;
    if text.is_empty() || text.contains(&0) {
        return None;
    }
    String::from_utf16(text).ok()
}

pub(super) fn distributions() -> Vec<String> {
    let path: Vec<u16> = r"Software\Microsoft\Windows\CurrentVersion\Lxss"
        .encode_utf16()
        .chain([0])
        .collect();
    let Some(root) = Key::open(HKEY_CURRENT_USER, &path, KEY_ENUMERATE_SUB_KEYS) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for index in 0..512 {
        let mut key = [0u16; 256];
        let mut len = key.len() as u32;
        // SAFETY: RegEnumKeyExW takes a capacity in UTF-16 code units.
        // No optional class or timestamp output is requested.
        let status = unsafe {
            RegEnumKeyExW(
                root.0,
                index,
                key.as_mut_ptr(),
                &mut len,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
            )
        };
        if status == ERROR_MORE_DATA {
            continue;
        }
        if status != ERROR_SUCCESS {
            break;
        }
        if len == 0 || len as usize >= key.len() {
            continue;
        }
        if let Some(child) = Key::open(root.0, &key[..=len as usize], KEY_QUERY_VALUE)
            && let Some(name) = child.name()
        {
            names.push(name);
        }
    }
    names
}

#[test]
fn names_require_a_complete_terminated_reg_sz() {
    let fixture = [65, 0, 0xd800];
    assert_eq!(decode(&fixture, 4).as_deref(), Some("A"));
    for size in [0, 1, 2, 3, 5, 6, 8, u32::MAX] {
        assert_eq!(decode(&fixture, size), None);
    }
    assert_eq!(decode(&[0xd800, 0], 4), None);
    assert_eq!(decode(&[65, 0, 66, 0], 8), None);
}
