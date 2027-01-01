//! Read an exact ordinary file from a pinned commit, without filters, checkout
//! or a working tree fallback. Keep raw text offsets for the preview buffer.
use super::{checked_path, oid, pinned, validate_commits};
use crate::communicate_limited;
use std::path::Path;

const MAX_LINES: usize = 100_000;
const MAX_LINE_BYTES: usize = 16 * 1024;

pub fn read_blob(root: &Path, commit: &str, path: &Path) -> Result<String, String> {
    let name = path.to_str().ok_or("Invalid Git path encoding")?;
    checked_path(name)?;
    #[cfg(windows)]
    let normalized = name.replace('\\', "/");
    #[cfg(windows)]
    let name = normalized.as_str();
    if name.contains('\0') || name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err("Expected an exact repository-relative file path".into());
    }
    validate_commits(root, &[commit])?;

    // Literal pathspecs and NUL termination preserve tabs, newlines, glob
    // characters and leading dashes. Check spelling and mode before reading
    // the object: a symlink's target string is itself stored as a blob.
    let entry = communicate_limited(
        pinned(root).args(["ls-tree", "-z", "--full-tree", commit, "--", name]),
        false,
        None,
        1,
    )?;
    let (header, actual) = std::str::from_utf8(&entry)
        .ok()
        .and_then(|s| s.strip_suffix('\0'))
        .and_then(|s| s.split_once('\t'))
        .ok_or("File not found in the selected commit")?;
    if actual != name {
        return Err("No exact file match in the selected commit".into());
    }
    let hash = header
        .strip_prefix("100644 blob ")
        .or_else(|| header.strip_prefix("100755 blob "))
        .ok_or("History preview only supports regular files")?;
    let bytes = communicate_limited(
        pinned(root).args(["cat-file", "blob", oid(hash)?]),
        false,
        None,
        2,
    )?;
    preview_text(bytes)
}

fn preview_text(bytes: Vec<u8>) -> Result<String, String> {
    let text = String::from_utf8(bytes).map_err(|_| "History preview requires UTF-8 text")?;
    let body = text.strip_prefix('\u{feff}').unwrap_or(&text).as_bytes();
    let mut lines = 1;
    let mut width = 0;
    for (i, &b) in body.iter().enumerate() {
        match b {
            0 => return Err("Cannot preview a binary history file".into()),
            b'\r' if body.get(i + 1) == Some(&b'\n') => continue,
            b'\r' | b'\n' => {
                width = 0;
                lines += 1;
                if lines > MAX_LINES {
                    return Err(format!("History preview is limited to {MAX_LINES} lines"));
                }
            }
            _ => {
                width += 1;
                if width > MAX_LINE_BYTES {
                    return Err(format!(
                        "Line {lines} exceeds the {MAX_LINE_BYTES}-byte preview limit"
                    ));
                }
            }
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{command, communicate, output, tests::fixture};
    use std::fs;

    fn git(root: &Path, args: &[&str]) -> String {
        String::from_utf8(output(command(root).args(args), false).unwrap())
            .unwrap()
            .trim_end()
            .to_owned()
    }

    // Store the exact bytes, independent of platform line-ending conversion,
    // permission flags, or whether the test host allows symlink creation.
    fn add(root: &Path, name: &str, bytes: &[u8], mode: &str) -> String {
        let id = communicate(
            command(root).args(["hash-object", "-w", "--stdin"]),
            false,
            Some(bytes.to_owned()),
        )
        .unwrap();
        let id = std::str::from_utf8(&id).unwrap().trim();
        git(
            root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("{mode},{id},{name}"),
            ],
        );
        id.to_owned()
    }

    #[test]
    fn exact_immutable_path_ignores_index_worktree_and_replacement_objects() {
        let dir = fixture();
        let root = dir.path();
        let name = "src/名 [a].txt";
        let body = "\u{feff}旧\r\n🦀\rdata\n";
        let blob = add(root, name, body.as_bytes(), "100755");
        let other = add(root, "src/名 a.txt", b"not a glob", "100644");
        #[cfg(not(windows))]
        add(root, "newline\nand\ttab", b"literal", "100644");
        git(root, &["commit", "-m", "snapshot"]);
        let original = git(root, &["rev-parse", "HEAD"]);
        add(root, name, b"second commit", "100644");
        git(root, &["commit", "-m", "later"]);
        add(root, name, b"staged", "100644");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join(name), "uncommitted").unwrap();
        git(root, &["replace", &blob, &other]);
        let replacement = git(root, &["commit-tree", "HEAD^{tree}", "-m", "replacement"]);
        git(root, &["replace", &original, &replacement]);
        assert_eq!(read_blob(root, &original, Path::new(name)).unwrap(), body);
        #[cfg(windows)]
        assert_eq!(
            read_blob(root, &original, Path::new("src\\名 [a].txt")).unwrap(),
            body
        );
        #[cfg(not(windows))]
        assert_eq!(
            read_blob(root, &original, Path::new("newline\nand\ttab")).unwrap(),
            "literal"
        );
        assert_eq!(git(root, &["show", &format!(":0:{name}")]), "staged");
        assert_eq!(fs::read_to_string(root.join(name)).unwrap(), "uncommitted");
    }

    #[test]
    fn only_regular_blobs_under_the_exact_commit_are_accepted() {
        let dir = fixture();
        let root = dir.path();
        let blob = add(root, "dir/file", b"content", "100644");
        git(root, &["commit", "-m", "base"]);
        let parent = git(root, &["rev-parse", "HEAD"]);
        git(
            root,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{parent},module"),
            ],
        );
        add(root, "link", b"dir", "120000");
        add(root, "with-zero", b"a\0b", "100644");
        add(root, "bytes", &[0xff, 0xfe], "100644");
        add(root, "empty", b"", "100644");
        git(root, &["commit", "-m", "special files"]);
        let tip = git(root, &["rev-parse", "HEAD"]);
        assert_eq!(read_blob(root, &tip, Path::new("empty")).unwrap(), "");
        for path in [
            "dir",
            "dir/file/",
            "dir/./file",
            "dir//file",
            "dir/*",
            "missing",
            "link",
            "link/file",
            "module",
            "with-zero",
            "bytes",
            "../outside",
            "",
            "/dir/file",
        ] {
            assert!(read_blob(root, &tip, Path::new(path)).is_err(), "{path}");
        }
        let tree = git(root, &["rev-parse", "HEAD^{tree}"]);
        for commit in ["HEAD", &tip[..8], &blob, &tree, "--all"] {
            assert!(
                read_blob(root, commit, Path::new("dir/file")).is_err(),
                "{commit}"
            );
        }
        let subdir = root.join("nested");
        fs::create_dir(&subdir).unwrap();
        assert!(read_blob(&subdir, &tip, Path::new("dir/file")).is_err());
    }

    #[test]
    fn limits_count_raw_bytes_and_physical_preview_rows() {
        let dir = fixture();
        let root = dir.path();
        let mut payload = ("x".repeat(1023) + "\n").repeat(2048);
        add(root, "exact", payload.as_bytes(), "100644");
        payload.push('x');
        add(root, "large", payload.as_bytes(), "100644");
        add(root, "wide", &vec![b'a'; MAX_LINE_BYTES + 1], "100644");
        add(root, "many", &vec![b'\r'; MAX_LINES], "100644");
        git(root, &["commit", "-m", "limits"]);
        let tip = git(root, &["rev-parse", "HEAD"]);
        assert_eq!(
            read_blob(root, &tip, Path::new("exact")).unwrap().len(),
            2 * 1024 * 1024
        );
        for (name, reason) in [("large", "2 MiB"), ("wide", "16384"), ("many", "100000")] {
            assert!(
                read_blob(root, &tip, Path::new(name))
                    .unwrap_err()
                    .contains(reason),
                "{name}"
            );
        }
        let exact = format!(
            "\u{feff}{}{}",
            "🦀".repeat(MAX_LINE_BYTES / 4),
            "\r\n".repeat(MAX_LINES - 1)
        );
        assert_eq!(preview_text(exact.as_bytes().to_owned()).unwrap(), exact);
    }
}
