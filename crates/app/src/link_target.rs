//! Interpret links only on activation. Keep the original spelling until after
//! detecting file:///./, since URL normalization removes the leading dot.
use super::*;
use percent_encoding::percent_decode_str;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Destination {
    File(PathBuf, String),
    Web(Url),
}

fn decoded(value: &str) -> Result<String, String> {
    let text = percent_decode_str(value)
        .decode_utf8()
        .map_err(|_| "Invalid UTF-8 in link")?;
    if text.chars().any(char::is_control) {
        return Err("Control character in link".into());
    }
    Ok(text.into_owned())
}

pub(in crate::app) fn web(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw).map_err(|_| "Invalid web address")?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.has_host()
        || !url.username().is_empty()
        || !raw
            .split_once("://")
            .is_some_and(|(_, tail)| !tail.starts_with('/'))
        || url.password().is_some()
        || raw.contains('\\')
    {
        return Err("Only HTTP and HTTPS links without credentials can open in the browser".into());
    }
    Ok(url)
}

pub(super) fn resolve(base: Option<&Path>, raw: &str) -> Result<Destination, String> {
    if raw.is_empty()
        || raw.trim() != raw
        || raw.chars().any(char::is_control)
        || raw.starts_with("//")
        || raw.starts_with(r"\\")
    {
        return Err("Invalid document link".into());
    }
    let (resource, fragment) = raw.split_once('#').unwrap_or((raw, ""));
    let relative_uri = resource
        .get(..10)
        .is_some_and(|p| p.eq_ignore_ascii_case("file:///./"));
    let drive = cfg!(windows)
        && resource.as_bytes().get(1) == Some(&b':')
        && resource
            .as_bytes()
            .get(2)
            .is_some_and(|b| matches!(b, b'/' | b'\\'));
    let file = if resource.is_empty() {
        base.ok_or("Save the document before following a fragment")?
            .to_owned()
    } else if relative_uri
        || drive
        || !resource
            .split(['/', '\\'])
            .next()
            .unwrap_or_default()
            .contains(':')
    {
        let name = decoded(if relative_uri {
            &resource[10..]
        } else {
            resource
        })?;
        if name.starts_with("//")
            || name.starts_with(r"\\")
            || name.contains("://")
            || name
                .get(if drive { 2 } else { 0 }..)
                .is_none_or(|s| s.contains(':'))
        {
            return Err("Unsupported file link".into());
        }
        let path = PathBuf::from(name);
        if path.is_absolute() {
            path
        } else {
            base.and_then(Path::parent)
                .ok_or("Save the document to resolve relative links")?
                .join(path)
        }
    } else {
        let url = Url::parse(resource).map_err(|_| "Invalid document URI")?;
        if url.scheme() != "file" {
            return web(raw).map(Destination::Web);
        }
        if url.has_host() || url.query().is_some() || url.path().starts_with("//") {
            return Err("Expected a local file URI".into());
        }
        url.to_file_path().map_err(|_| "Invalid file URL")?
    };
    check_file(&file)?;
    let file = dunce::canonicalize(&file).map_err(|e| format!("{} · {e}", file.display()))?;
    check_file(&file)?;
    if !file.is_file() {
        return Err("Link does not point to a regular file".into());
    }
    Ok(Destination::File(file, decoded(fragment)?))
}

fn check_file(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || path.to_string_lossy().starts_with(r"\\") || path.to_string_lossy().starts_with("//")
        || path.components().any(|part|matches!(part,std::path::Component::Normal(s) if s.to_string_lossy().contains(':') || s.to_string_lossy().chars().any(char::is_control))){
        return Err("Expected a local file path".into())
    }
    Ok(())
}

pub(super) fn position(fragment: &str, text: &str) -> Result<(usize, usize), String> {
    if fragment.is_empty() {
        return Ok((1, 1));
    }
    let first = fragment.split('-').next().unwrap_or_default();
    let point = first.strip_prefix(['L', 'l']).unwrap_or(first);
    let (line, column) = point.split_once([',', ':', 'C']).unwrap_or((point, "1"));
    if let (Ok(line), Ok(column)) = (line.parse::<u32>(), column.parse::<u32>())
        && line > 0
        && column > 0
    {
        return Ok((line as usize, column as usize));
    }
    // GitHub-style fragment links to Markdown ATX headings.
    let wanted = fragment.to_lowercase();
    let mut slugs = HashMap::<String, usize>::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim_start();
        let label = line.trim_start_matches('#');
        if !(1..=6).contains(&(line.len() - label.len())) || !label.starts_with(char::is_whitespace)
        {
            continue;
        }
        let slug: String = label
            .trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || c.is_whitespace() || matches!(c, '-' | '_'))
            .map(|c| if c.is_whitespace() { '-' } else { c })
            .collect();
        let n = slugs.entry(slug.clone()).or_default();
        if (*n == 0 && slug == wanted) || (*n > 0 && format!("{slug}-{n}") == wanted) {
            return Ok((i + 1, 1));
        }
        *n += 1;
    }
    Err(format!("Heading or line not found · {fragment}"))
}

pub(in crate::app) fn open_browser(url: &Url) -> Result<(), String> {
    let safe = web(url.as_str())?;
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        let address: Vec<u16> = safe.as_str().encode_utf16().chain([0]).collect();
        // SAFETY: the only non-null strings are NUL terminated and live for
        // the entire call. No command interpreter or parameters are involved.
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                windows_sys::core::w!("open"),
                address.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if (rc as isize) <= 32 {
            return Err("Could not launch the default browser".into());
        }
    }
    #[cfg(not(windows))]
    {
        let bin = if cfg!(target_os = "macos") {
            "/usr/bin/open"
        } else {
            "xdg-open"
        };
        let mut child = std::process::Command::new(bin)
            .arg(safe.as_str())
            .spawn()
            .map_err(|e| e.to_string())?;
        thread::spawn(move || {
            let _ = child.wait();
        });
    }
    Ok(())
}
