//! Rust continuous test input filtering and reviewed Cargo configuration.
//!
//! Watching a target authorizes changing its Rust source, not a different
//! Cargo invocation. Capture only the launch inputs inside this workspace.
//! Nothing here invokes Cargo, resolves registries or scans the source tree.
use super::Case;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fmt,
    path::{Component, Path, PathBuf},
    sync::Arc,
};
use toml::Value;

const MAX_TARGETS: usize = 4096;
const MAX_DIRECTORIES: usize = 1024;
const MAX_SOURCES: usize = 32_768;
const MAX_DEPTH: usize = 96;
const MAX_INPUTS: usize = 8192;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const LIMIT: &str = "Too many inputs for continuous testing. Select fewer test targets.";

fn same(name: &OsStr, wanted: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case(OsStr::new(wanted))
    } else {
        name == wanted
    }
}

// Watchers use normal paths; Windows canonicalize() returns extended paths.
// Do not canonicalize events: the path may have just been removed.
fn under<'a>(root: &Path, path: &'a Path) -> Option<&'a Path> {
    if let Ok(relative) = path.strip_prefix(root) {
        return Some(relative);
    }
    #[cfg(windows)]
    {
        use std::path::Prefix::{Disk, VerbatimDisk};
        let mut actual = path.components();
        let mut expected = root.components();
        let drive = |c: Component<'_>| match c {
            Component::Prefix(prefix) => match prefix.kind() {
                Disk(d) | VerbatimDisk(d) => Some(d.to_ascii_uppercase()),
                _ => None,
            },
            _ => None,
        };
        if drive(actual.next()?)? != drive(expected.next()?)? {
            return None;
        }
        for c in expected {
            if !c
                .as_os_str()
                .eq_ignore_ascii_case(actual.next()?.as_os_str())
            {
                return None;
            }
        }
        return Some(actual.as_path());
    }
    #[cfg(not(windows))]
    None
}

fn excluded(name: &OsStr) -> bool {
    [
        ".git",
        ".hg",
        ".svn",
        ".venv",
        "__pycache__",
        "node_modules",
        "target",
        ".fingerprint",
        ".rustup",
    ]
    .iter()
    .any(|s| same(name, s))
}

/// Cheap lexical check for notifications (including the old side of a rename).
/// In particular Cargo.lock and Cargo's own generated files must never feed
/// the continuous runner back into itself.
pub fn relevant(root: &Path, path: &Path) -> bool {
    let Some(relative) = under(root, path) else {
        return false;
    };
    let mut parent = OsStr::new("");
    for part in relative.components() {
        let Component::Normal(name) = part else {
            return false;
        };
        if excluded(name)
            || (same(parent, ".cargo") && (same(name, "registry") || same(name, "git")))
            || ((same(parent, "debug") || same(parent, "release"))
                && (same(name, "build") || same(name, "incremental") || same(name, "deps")))
        {
            return false;
        }
        parent = name;
    }
    let name = parent;
    relative.extension().is_some_and(|s| same(s, "rs"))
        || same(name, "Cargo.toml")
        || same(name, "rust-toolchain")
        || same(name, "rust-toolchain.toml")
        || ((same(name, "config") || same(name, "config.toml"))
            && relative
                .parent()
                .and_then(Path::file_name)
                .is_some_and(|p| same(p, ".cargo")))
}

type Target = (PathBuf, String, String);

#[derive(Clone, PartialEq, Eq)]
pub struct Context {
    root: PathBuf,
    canonical: PathBuf,
    targets: BTreeSet<Target>,
    // Missing controls matter too: creating or deleting .cargo/config must
    // revoke approval even if every test case still has the same name.
    inputs: BTreeMap<PathBuf, Option<Arc<str>>>,
}

// Cargo configuration and scripts can contain private values.
impl fmt::Debug for Context {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Context")
            .field("root", &self.root)
            .field("targets", &self.targets)
            .field("inputs", &self.inputs.keys())
            .finish()
    }
}

impl Context {
    fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        under(&self.root, path).or_else(|| under(&self.canonical, path))
    }

    /// Match non-standard build scripts as well as normal configuration.
    pub fn tracks(&self, path: &Path) -> bool {
        let Some(key) = self.relative(path) else {
            return false;
        };
        self.inputs.contains_key(key)
            || (cfg!(windows)
                && self
                    .inputs
                    .keys()
                    .any(|p| p.as_os_str().eq_ignore_ascii_case(key.as_os_str())))
    }

    /// A previously approved superset may be narrowed. Compare all inputs
    /// of the *remaining* targets, so unrelated removed packages can vanish.
    pub fn permits(&self, current: &Self) -> bool {
        self.canonical == current.canonical
            && current.targets.is_subset(&self.targets)
            && current
                .inputs
                .iter()
                .all(|(path, value)| self.inputs.get(path) == Some(value))
    }

    pub fn capture(root: &Path, selected: &[Case]) -> Result<Self, String> {
        let root = std::path::absolute(root).map_err(|e| e.to_string())?;
        let meta = root
            .symlink_metadata()
            .map_err(|e| format!("{}: {e}", root.display()))?;
        if redirected(&meta) || !meta.is_dir() {
            return Err("Continuous testing needs a workspace folder".into());
        }
        let canonical = root
            .canonicalize()
            .map_err(|e| format!("{}: {e}", root.display()))?;
        let mut context = Self {
            root,
            canonical,
            targets: BTreeSet::new(),
            inputs: BTreeMap::new(),
        };
        let mut dirs = BTreeSet::new();
        let mut manifests = BTreeSet::new();
        let mut sources = BTreeSet::new();
        for case in selected {
            let stale = || "Invalid or stale test selection. Refresh tests.".to_owned();
            if context.relative(&case.root) != Some(Path::new("")) {
                return Err(stale());
            }
            let manifest = context.relative(&case.manifest).ok_or_else(stale)?;
            let source = context.relative(&case.path).ok_or_else(stale)?;
            if manifest.file_name() != Some(OsStr::new("Cargo.toml"))
                || manifest.as_os_str().len() > 8192
                || manifest.components().count() > MAX_DEPTH
                || case.package.is_empty()
                || case.package.len() > 4096
                || case.target.len() > 4096
            {
                return Err(stale());
            }
            if sources.insert(source) {
                if sources.len() > MAX_SOURCES {
                    return Err(LIMIT.into());
                }
                if regular(&context.canonical, source)?.is_none() {
                    return Err(stale());
                }
            }
            if manifests.insert(manifest.to_owned()) {
                for dir in manifest.parent().ok_or_else(stale)?.ancestors() {
                    dirs.insert(dir.to_owned());
                    if dirs.len() > MAX_DIRECTORIES {
                        return Err(LIMIT.into());
                    }
                }
            }
            if context.targets.insert((
                manifest.to_owned(),
                case.package.clone(),
                case.target.clone(),
            )) {
                super::target_args(&case.target)?;
                if context.targets.len() > MAX_TARGETS {
                    return Err(LIMIT.into());
                }
            }
        }
        let mut budget = MAX_BYTES;
        let mut packages = BTreeSet::new();
        for dir in dirs {
            for file in [
                ".cargo/config",
                ".cargo/config.toml",
                "rust-toolchain",
                "rust-toolchain.toml",
            ] {
                context.input(&dir.join(file), &mut budget)?;
            }
            packages.insert(dir);
        }
        let mut visited = BTreeSet::new();
        while let Some(dir) = packages.pop_first() {
            if !visited.insert(dir.clone()) {
                continue;
            }
            if visited.len() > MAX_DIRECTORIES {
                return Err(LIMIT.into());
            }
            let path = dir.join("Cargo.toml");
            let Some(text) = context.input(&path, &mut budget)? else {
                if manifests.contains(&path) {
                    return Err(format!("Missing test manifest: {}", path.display()));
                }
                continue;
            };
            let doc: Value = toml::from_str(text.trim_start_matches('\u{feff}'))
                .map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
            if let Some(pkg) = doc.get("package") {
                let script = match pkg.get("build") {
                    Some(Value::Boolean(false)) => None,
                    Some(Value::String(name)) => Some(name.as_str()),
                    None | Some(Value::Boolean(true)) => Some("build.rs"),
                    _ => return Err(format!("Invalid build script in {}", path.display())),
                };
                if let Some(script) = script {
                    let key = context.resolve(&dir, script).ok_or_else(|| {
                        format!("Build script outside the workspace in {}", path.display())
                    })?;
                    context.input(&key, &mut budget)?;
                }
                if let Some(parent) = pkg.get("workspace").and_then(Value::as_str) {
                    let workspace = context
                        .resolve(&dir, parent)
                        .ok_or("Package redirects to a workspace outside this folder")?;
                    packages.insert(workspace);
                }
            }
            // Only follow literal local path dependencies. In particular,
            // never probe an external sibling checkout or the Cargo cache.
            for dep in dependencies(&doc) {
                if let Some(local) = context.resolve(&dir, dep) {
                    packages.insert(local);
                    if packages.len() > MAX_DIRECTORIES {
                        return Err(LIMIT.into());
                    }
                }
            }
        }
        Ok(context)
    }

    fn input(&mut self, key: &Path, budget: &mut usize) -> Result<Option<Arc<str>>, String> {
        if let Some(previous) = self.inputs.get(key) {
            return Ok(previous.clone());
        }
        if self.inputs.len() >= MAX_INPUTS {
            return Err(LIMIT.into());
        }
        let value = if let Some(path) = regular(&self.canonical, key)? {
            let text = devet_files::read(&path)?;
            *budget = budget
                .checked_sub(text.len())
                .ok_or("Continuous test inputs exceed 16 MiB")?;
            Some(Arc::<str>::from(text))
        } else {
            None
        };
        self.inputs.insert(key.to_owned(), value.clone());
        Ok(value)
    }

    fn resolve(&self, dir: &Path, raw: &str) -> Option<PathBuf> {
        if raw.is_empty() || raw.len() > 4096 || raw.contains('\0') {
            return None;
        }
        let path = Path::new(raw);
        let (mut result, relative) = if path.is_absolute() {
            (PathBuf::new(), self.relative(path)?)
        } else {
            (dir.to_owned(), path)
        };
        let mut descending = false;
        for part in relative.components() {
            match part {
                Component::CurDir => {}
                Component::Normal(name) => {
                    descending = true;
                    result.push(name);
                }
                // Do not normalize through a possible symlink, e.g. link/../x.
                Component::ParentDir if !descending && result.pop() => {}
                _ => return None,
            }
        }
        Some(result)
    }
}

fn dependencies(doc: &Value) -> impl Iterator<Item = &str> {
    fn values(v: &Value) -> impl Iterator<Item = &Value> {
        v.as_table().into_iter().flat_map(|t| t.values())
    }
    std::iter::once(doc)
        .chain(doc.get("workspace"))
        .chain(doc.get("target").into_iter().flat_map(values))
        .flat_map(|section| {
            [
                "dependencies",
                "dev-dependencies",
                "dev_dependencies",
                "build-dependencies",
                "build_dependencies",
            ]
            .into_iter()
            .filter_map(move |key| section.get(key))
        })
        .chain(doc.get("patch").into_iter().flat_map(values))
        .chain(doc.get("replace"))
        .flat_map(values)
        .filter_map(|entry| entry.get("path")?.as_str())
}

fn redirected(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    meta.is_symlink()
}

// Check every existing ancestor before descending. A missing optional file
// is distinct from an unreadable file, dangling link or directory junction.
fn regular(root: &Path, relative: &Path) -> Result<Option<PathBuf>, String> {
    let mut path = root.to_owned();
    let mut parts = relative.components().peekable();
    if parts.peek().is_none() || relative.as_os_str().len() > 8192 {
        return Err(LIMIT.into());
    }
    let mut depth = 0;
    while let Some(part) = parts.next() {
        depth += 1;
        if depth > MAX_DEPTH {
            return Err(LIMIT.into());
        }
        let Component::Normal(name) = part else {
            return Err("Test input is outside the workspace".into());
        };
        #[cfg(windows)]
        if name
            .as_encoded_bytes()
            .iter()
            .any(|b| matches!(*b, b':' | b'/' | b'\\'))
            || name
                .as_encoded_bytes()
                .last()
                .is_some_and(|b| matches!(*b, b'.' | b' '))
        {
            return Err("Invalid Windows test input path".into());
        }
        path.push(name);
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(err) => return Err(format!("{}: {err}", path.display())),
        };
        let expected_kind = if parts.peek().is_some() {
            meta.is_dir()
        } else {
            meta.is_file()
        };
        if redirected(&meta) || !expected_kind {
            return Err(format!("Unsafe continuous test input: {}", path.display()));
        }
    }
    Ok(Some(path))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::{TempDir, tempdir};

    const MANIFEST: &str = "[package]\nname='alpha'\nversion='0.1.0'\n";

    fn write(root: &Path, path: &str, text: &str) {
        let target = root.join(path);
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(target, text).unwrap();
    }

    fn workspace() -> TempDir {
        let dir = tempdir().unwrap();
        write(
            dir.path(),
            "Cargo.toml",
            "[workspace]\nmembers=['crates/alpha']\n",
        );
        write(dir.path(), "crates/alpha/Cargo.toml", MANIFEST);
        write(
            dir.path(),
            "crates/alpha/src/lib.rs",
            "#[test] fn first() {}",
        );
        dir
    }

    fn snapshot(root: &Path) -> Context {
        let tests = crate::discover(root).unwrap();
        assert!(!tests.is_empty());
        Context::capture(root, &tests).unwrap()
    }

    #[test]
    fn notifications_are_local_and_work_even_after_removal() {
        let dir = workspace();
        let root = dir.path();
        for path in [
            "Cargo.toml",
            "crate/build.rs",
            "src/build/parser.rs",
            "tests/新.rs",
            "rust-toolchain",
            "nested/rust-toolchain.toml",
            ".cargo/config",
            "crates/foo/.cargo/config.toml",
        ] {
            assert!(relevant(root, &root.join(path)), "{path}");
        }
        for path in [
            "",
            "Cargo.lock",
            "crates/a/Cargo.lock",
            "README.md",
            "target/generated.rs",
            "crates/alpha/target/debug/build/name/out/schema.rs",
            "custom/release/build/x/out/lib.rs",
            "tmp/.fingerprint/pkg/Cargo.toml",
            ".cargo/registry/src/x/lib.rs",
            ".cargo/git/checkouts/x/build.rs",
            ".git/refs/foo.rs",
            "nested/.git/Cargo.toml",
            "nested/node_modules/Cargo.toml",
            "config.toml",
            "rust-toolchain.toml.bak",
            "../other/build.rs",
            "a/../../outside.rs",
        ] {
            assert!(!relevant(root, &root.join(path)), "{path}");
        }
        assert!(!relevant(
            root,
            &root.with_extension("elsewhere").join("lib.rs")
        ));
        let source = root.join("crates/alpha/src/lib.rs");
        fs::remove_file(&source).unwrap();
        assert!(relevant(root, &source));
    }

    #[test]
    fn edits_and_additional_cases_are_not_new_cargo_targets() {
        let dir = workspace();
        let root = dir.path();
        let before = snapshot(root);
        write(
            root,
            "crates/alpha/src/lib.rs",
            "\n#[test] fn renamed() {}\nmod tests;",
        );
        write(root, "crates/alpha/src/tests.rs", "#[test] fn second() {}");
        write(root, "Cargo.lock", "# generated");
        write(root, "target/inner/Cargo.toml", "invalid");
        let mut cases = crate::discover(root).unwrap();
        assert_eq!(cases.len(), 2);
        cases.reverse();
        cases.push(cases[0].clone());
        assert_eq!(before, Context::capture(root, &cases).unwrap());
        write(root, "crates/alpha/tests/smoke.rs", "#[test] fn smoke() {}");
        let expanded = snapshot(root);
        assert!(!before.permits(&expanded));
        assert!(expanded.permits(&before));
        assert!(expanded.permits(&Context::capture(root, &[]).unwrap()));
        assert!(!root.join("crates/alpha/Cargo.lock").exists());
    }

    #[test]
    fn narrowing_drops_only_the_removed_packages_controls() {
        let dir = workspace();
        let root = dir.path();
        write(root, "crates/beta/Cargo.toml", "[package]\nname='beta'\n");
        write(root, "crates/beta/src/lib.rs", "#[test] fn first() {}");
        let all = crate::discover(root).unwrap();
        assert_eq!(all.len(), 2);
        let approved = Context::capture(root, &all).unwrap();
        write(root, "crates/beta/build.rs", "fn main() {}");
        assert!(!approved.permits(&snapshot(root)));
        let alpha = &all[..1];
        assert!(approved.permits(&Context::capture(root, alpha).unwrap()));
        write(root, "crates/.cargo/config", "[build]\njobs=2");
        assert!(!approved.permits(&Context::capture(root, alpha).unwrap()));
    }

    #[test]
    fn configuration_contents_presence_and_ancestry_all_matter() {
        let dir = workspace();
        let root = dir.path();
        let selection = crate::discover(root).unwrap();
        let capture = || Context::capture(root, &selection).unwrap();
        let empty = capture();
        for name in [
            ".cargo/config",
            ".cargo/config.toml",
            "rust-toolchain",
            "rust-toolchain.toml",
            "crates/.cargo/config",
            "crates/rust-toolchain.toml",
            "crates/alpha/.cargo/config.toml",
            "crates/alpha/rust-toolchain",
            "crates/alpha/build.rs",
        ] {
            let path = root.join(name);
            assert!(empty.tracks(&path), "{name}");
            write(root, name, "# private-1");
            let configured = capture();
            assert!(!format!("{configured:?}").contains("private-1"));
            assert!(!empty.permits(&configured), "created {name}");
            write(root, name, "# private-2");
            assert!(!configured.permits(&capture()), "changed {name}");
            fs::remove_file(path).unwrap();
            assert!(!configured.permits(&capture()), "removed {name}");
            assert_eq!(empty, capture());
        }
        for name in ["Cargo.toml", "crates/alpha/Cargo.toml"] {
            let original = fs::read_to_string(root.join(name)).unwrap();
            write(root, name, &format!("{original}\n# revised\n"));
            assert!(!empty.permits(&capture()), "{name}");
            write(root, name, &original);
        }
        assert!(!empty.tracks(&root.join("Cargo.lock")));
        assert!(!empty.tracks(&root.join("../Cargo.toml")));
        assert!(!root.join("target").exists());
    }

    #[test]
    fn custom_scripts_and_path_dependencies_are_bounded_to_the_workspace() {
        let dir = workspace();
        let root = dir.path();
        write(
            root,
            "crates/alpha/Cargo.toml",
            &format!(
                "\u{feff}{MANIFEST}build='../scripts/build.custom'\n\
             [build-dependencies]\nhelper={{path='../helper'}}\n\
             [dependencies]\nexternal={{path='../../../outside'}}\n"
            ),
        );
        write(root, "crates/scripts/build.custom", "fn main() {}");
        write(
            root,
            "crates/helper/Cargo.toml",
            "[package]\nname='helper'\n[dependencies]\nalpha={path='../alpha'}",
        );
        let approved = snapshot(root);
        assert!(approved.tracks(&root.join("crates/scripts/build.custom")));
        assert!(!approved.tracks(&root.join("crates/alpha/build.rs")));
        assert!(!approved.tracks(&root.join("../outside/Cargo.toml")));
        assert!(approved.tracks(&root.join("crates/helper/build.rs")));
        write(root, "crates/alpha/build.rs", "ignored");
        assert_eq!(approved, snapshot(root));
        write(root, "crates/helper/build.rs", "fn main() {}");
        assert!(!approved.permits(&snapshot(root)));
        let previous = snapshot(root);
        write(
            root,
            "crates/scripts/build.custom",
            "fn main() { println!(); }",
        );
        assert!(!previous.permits(&snapshot(root)));
        write(
            root,
            "crates/alpha/Cargo.toml",
            &format!("{MANIFEST}build=false\n"),
        );
        let disabled = snapshot(root);
        assert!(!disabled.tracks(&root.join("crates/alpha/build.rs")));
        assert!(!disabled.tracks(&root.join("crates/helper/Cargo.toml")));
    }

    #[test]
    fn malformed_stale_oversized_or_redirected_inputs_fail_closed() {
        let dir = workspace();
        let root = dir.path();
        let selection = crate::discover(root).unwrap();
        let other = workspace();
        assert!(Context::capture(other.path(), &selection).is_err());
        assert!(!snapshot(root).permits(&snapshot(other.path())));
        for build in ["../../../outside", "link/../build.rs", ""] {
            write(
                root,
                "crates/alpha/Cargo.toml",
                &format!("{MANIFEST}build='{build}'"),
            );
            assert!(Context::capture(root, &selection).is_err(), "{build}");
        }
        write(root, "crates/alpha/Cargo.toml", "invalid");
        assert!(Context::capture(root, &selection).is_err());
        write(root, "crates/alpha/Cargo.toml", MANIFEST);
        write(
            root,
            "crates/alpha/build.rs",
            &"x".repeat(devet_files::MAX_BYTES as usize + 1),
        );
        assert!(Context::capture(root, &selection).is_err());
        fs::remove_file(root.join("crates/alpha/build.rs")).unwrap();
        let mut context = Context::capture(root, &[]).unwrap();
        assert!(context.input(Path::new("Cargo.toml"), &mut 2).is_err());
        let mut invalid = selection.clone();
        invalid[0].path = root.join("../outside.rs");
        assert!(Context::capture(root, &invalid).is_err());
        let too_many = (0..=MAX_TARGETS)
            .map(|i| Case {
                target: format!("test:t{i}"),
                ..selection[0].clone()
            })
            .collect::<Vec<_>>();
        assert!(Context::capture(root, &too_many).is_err());
        fs::remove_file(root.join("crates/alpha/Cargo.toml")).unwrap();
        assert!(Context::capture(root, &selection).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_files_dangling_controls_and_parent_directories_are_not_followed() {
        use std::os::unix::fs::symlink;
        let dir = workspace();
        let root = dir.path();
        let outside = workspace();
        let tests = crate::discover(root).unwrap();
        for (from, to) in [
            ("missing", "rust-toolchain"),
            ("Cargo.toml", "crates/alpha/build.rs"),
            (".", ".cargo"),
            ("crates/alpha/src/lib.rs", "crates/alpha/src/lib.rs"),
            ("crates/alpha/Cargo.toml", "crates/alpha/Cargo.toml"),
        ] {
            let link = root.join(to);
            if link.exists() {
                fs::remove_file(&link).unwrap();
            }
            symlink(outside.path().join(from), &link).unwrap();
            assert!(Context::capture(root, &tests).is_err(), "{to}");
            fs::remove_file(&link).unwrap();
            if to.ends_with("lib.rs") {
                write(root, to, "#[test] fn first() {}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_drive_and_extended_spellings_match_deleted_paths_and_controls() {
        let dir = workspace();
        let root = dir.path();
        let canonical = root.canonicalize().unwrap();
        let selection = crate::discover(root).unwrap();
        let context = Context::capture(&canonical, &selection).unwrap();
        assert!(context.tracks(&root.join(".cargo").join("config.toml")));
        assert!(context.tracks(&canonical.join("crates").join("alpha").join("build.rs")));
        assert!(relevant(&canonical, &root.join("crates/alpha/removed.rs")));
        assert!(!relevant(
            root,
            &canonical.join("TARGET").join("generated.rs")
        ));
    }
}
