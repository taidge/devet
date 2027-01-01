//! Compare ordered Explorer selections without saving open buffers.
use super::*;
use std::{fs, path::Component, time::SystemTime};

const CHANGED: &str = "A comparison file changed. Compare the files again.";

#[derive(PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    identity: (u64, u64),
}

/// Folder boundaries apply to both sides, including a previously chosen
/// source. Reject links and redirected parents before following a menu path.
fn inspect(root: &Path, path: &Path) -> Result<Stamp, String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| "Choose a file in this workspace")?;
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
    {
        return Err("Choose a file in this workspace".into());
    }
    let error = |e| format!("{}: {e}", path.display());
    let meta = fs::symlink_metadata(path).map_err(error)?;
    if !meta.is_file() || dunce::canonicalize(path).map_err(error)? != path {
        return Err(format!(
            "Choose a regular workspace file: {}",
            path.display()
        ));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0
            || relative.as_os_str().as_encoded_bytes().contains(&b':')
        {
            return Err("Choose a regular workspace file".into());
        }
    }
    Ok(Stamp {
        len: meta.len(),
        modified: meta.modified().ok(),
        created: meta.created().ok(),
        #[cfg(unix)]
        identity: {
            use std::os::unix::fs::MetadataExt;
            (meta.dev(), meta.ino())
        },
    })
}

#[derive(PartialEq, Eq)]
enum Version {
    Editor(u64, u64),
    Disk(Stamp),
}

struct Source {
    path: PathBuf,
    version: Version,
}

fn document<'a>(app: &'a App, path: &Path) -> Option<&'a Document> {
    let id = app.tabs.find_path(path)?;
    app.tabs.docs.iter().find(|doc| doc.id == id)
}

impl Source {
    fn capture(app: &App, path: &Path) -> Result<(Self, Option<String>), String> {
        let stamp = inspect(&app.root, path)?;
        let (version, text) = match document(app, path) {
            Some(doc) => {
                if doc.text.len() > workspace::MAX_BYTES as usize {
                    return Err(format!("{} exceeds the 2 MiB editor limit", path.display()));
                }
                (
                    Version::Editor(doc.id, doc.revision),
                    Some(doc.text.clone()),
                )
            }
            None => (Version::Disk(stamp), None),
        };
        Ok((
            Self {
                path: path.to_owned(),
                version,
            },
            text,
        ))
    }

    fn read(&self, root: &Path, buffer: Option<String>) -> Result<String, String> {
        if let Some(text) = buffer {
            return Ok(text);
        }
        let check = || {
            if Version::Disk(inspect(root, &self.path)?) != self.version {
                return Err(CHANGED.to_owned());
            }
            Ok(())
        };
        check()?;
        let raw = workspace::read(&self.path)?;
        check()?;
        // Match Document's single BOM removal and logical LF line endings.
        Ok(raw
            .strip_prefix('\u{feff}')
            .unwrap_or(&raw)
            .replace("\r\n", "\n")
            .replace('\r', "\n"))
    }

    fn current(&self, app: &App) -> bool {
        let Ok(stamp) = inspect(&app.root, &self.path) else {
            return false;
        };
        let now = match document(app, &self.path) {
            Some(doc) => Version::Editor(doc.id, doc.revision),
            None => Version::Disk(stamp),
        };
        now == self.version
    }
}

pub(super) struct Completed {
    id: u64,
    root: PathBuf,
    sources: [Source; 2],
    result: Result<crate::git::Patch, String>,
}

impl App {
    pub(super) fn compare_files(
        &mut self,
        cmd: &str,
        resources: Vec<PathBuf>,
    ) -> Result<(), String> {
        // File-menu actions can arrive directly, bypassing App::cmd.
        self.comparison += 1;
        let (left, right) = match (cmd, resources.as_slice()) {
            ("selectForCompare", [path]) => {
                inspect(&self.root, path)?;
                self.compare_source = Some(path.clone());
                self.status(format!(
                    "Selected for comparison: {}",
                    relative(&self.root, path)
                ));
                return Ok(());
            }
            ("compareFiles", [path]) => (
                self.compare_source
                    .as_ref()
                    .ok_or("Select a file for comparison first")?,
                path,
            ),
            ("compareSelected", [a, b]) => (a, b),
            ("compareSelected", _) => return Err("Select exactly two files to compare".into()),
            ("selectForCompare" | "compareFiles", _) => return Err("Select one file".into()),
            _ => return Err("Unknown comparison command".into()),
        };
        if left == right
            || (cfg!(windows) && left.as_os_str().eq_ignore_ascii_case(right.as_os_str()))
        {
            return Err("Select two different files".into());
        }
        let (left, before) = Source::capture(self, left)?;
        let (right, after) = Source::capture(self, right)?;
        let (id, root, bus) = (self.comparison, self.root.clone(), self.bus.clone());
        thread::Builder::new()
            .name("file-compare".into())
            .spawn(move || {
                let result = left.read(&root, before).and_then(|a| {
                    let b = right.read(&root, after)?;
                    compare::compare_text(&a, &b)
                });
                bus.post(Message::FileComparison(Box::new(Completed {
                    id,
                    root,
                    sources: [left, right],
                    result,
                })));
            })
            .map_err(|e| format!("Could not start file comparison: {e}"))?;
        Ok(())
    }

    pub(super) fn file_comparison_done(&mut self, done: Completed) {
        if self.comparison != done.id || self.root != done.root {
            return;
        }
        if !done.sources.iter().all(|source| source.current(self)) {
            self.status(CHANGED);
            return;
        }
        match done.result {
            Ok(patch) => {
                let [left, right] = done.sources.map(|s| relative(&self.root, &s.path));
                self.text_diff(format!("{left} → {right}"), patch);
            }
            Err(error) => self.status(error),
        }
    }
}

#[cfg(test)]
#[path = "file_compare_tests.rs"]
mod tests;
