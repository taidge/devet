//! Resolve a native drop against the visible tree. Move and copy share the
//! same review, disk transaction and undo path as individual file commands.
use super::*;

fn numbered(digits: &str) -> Option<String> {
    let n = digits.parse::<u32>().ok()?;
    (n < 1 << 30).then(|| format!("{:0width$}", n + 1, width = digits.len()))
}

fn next_name(name: &str, dir: bool, smart: bool) -> String {
    let dot = name
        .rfind('.')
        .filter(|&i| !dir && (smart || i != 0))
        .unwrap_or(name.len());
    let (stem, ext) = name.split_at(dot);
    if !smart {
        if let Some((prefix, n)) = stem.rsplit_once(" copy")
            && !prefix.is_empty()
        {
            if n.is_empty() {
                return format!("{stem} 2{ext}");
            }
            if let Some(digits) = n.strip_prefix(' ')
                && let Ok(i) = digits.parse::<u32>()
                && i < 1 << 30
            {
                return if i == 0 {
                    format!("{prefix} copy{ext}")
                } else {
                    format!("{prefix} copy {}{ext}", i + 1)
                };
            }
        }
        return format!("{stem} copy{ext}");
    }
    if !ext.is_empty() {
        // Keep the width and any compound extension, e.g. map-007.test.rs.
        for (dot, _) in name.rmatch_indices('.') {
            let prefix = &name[..dot];
            let i = prefix.trim_end_matches(|c: char| c.is_ascii_digit()).len();
            if (i == 0 || prefix[..i].ends_with(['.', '_', '-']))
                && let Some(n) = numbered(&prefix[i..])
            {
                return format!("{}{n}{}", &prefix[..i], &name[dot..]);
            }
        }
    } else {
        let i = name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
        if let Some(n) = numbered(&name[i..]) {
            return format!("{}{n}", &name[..i]);
        }
    }
    let rest = name.trim_start_matches(|c: char| c.is_ascii_digit());
    if (dir || (!ext.is_empty() && rest.starts_with(['.', '-', '_'])))
        && let Some(n) = numbered(&name[..name.len() - rest.len()])
    {
        return format!("{n}{rest}");
    }
    if ext.is_empty() && !dir {
        format!("{name}1")
    } else {
        format!("{stem}.1{ext}")
    }
}

fn unoccupied(
    folder: &Path,
    name: &str,
    dir: bool,
    naming: &str,
    reserved: &mut HashSet<String>,
) -> Result<PathBuf, String> {
    let mut name = name.to_owned();
    for _ in 0..10000 {
        let path = folder.join(&name);
        let key = if cfg!(windows) {
            name.to_lowercase()
        } else {
            name.clone()
        };
        match std::fs::symlink_metadata(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if reserved.insert(key) {
                    return Ok(path);
                }
            }
            Err(e) => return Err(e.to_string()),
        }
        if naming == "disabled" {
            return Err(format!("Destination already exists · {name}"));
        }
        name = next_name(&name, dir, naming == "smart");
    }
    Err("Too many conflicting names".into())
}

impl App {
    pub(in crate::app) fn drag_sources(&self, path: &Path) -> Vec<PathBuf> {
        if self.panel != "explorer"
            || self.files.busy
            || self.git_writing()
            || !self.files.rows.iter().any(|(p, _)| p == path)
        {
            return Vec::new();
        }
        if devet_config::settings::load(&self.root).ok().and_then(|s| {
            s.get("explorer.enableDragAndDrop")
                .and_then(|v| v.as_bool())
        }) == Some(false)
        {
            return Vec::new();
        }
        let selected = self.files.selection.selected();
        if selected.iter().any(|p| p == path) {
            selected.to_vec()
        } else {
            vec![path.to_owned()]
        }
    }
    pub(in crate::app) fn explorer_drop(
        &mut self,
        paths: Vec<PathBuf>,
        target: PathBuf,
        copy: bool,
    ) -> Result<(), String> {
        if self.panel != "explorer"
            || !self.ui.palette.get_untracked().is_empty()
            || self.files.busy
            || self.git_writing()
        {
            return Err("Explorer is not available".into());
        }
        let settings = devet_config::settings::load(&self.root).unwrap_or_default();
        let enabled = |key: &str| settings.get(key).and_then(|v| v.as_bool()) != Some(false);
        if !enabled("explorer.enableDragAndDrop") {
            return Err("Explorer drag and drop is disabled".into());
        }
        let naming = if copy {
            settings
                .get("explorer.incrementalNaming")
                .and_then(|v| v.as_str())
                .unwrap_or("simple")
        } else {
            "disabled"
        };
        let visible = self.ui.tree.with_untracked(|rows| {
            rows.iter()
                .filter_map(|row| match &row.action {
                    Action::Toggle(p) => Some((p.clone(), true)),
                    Action::Open(p, _) => Some((p.clone(), false)),
                    _ => None,
                })
                .collect::<HashMap<_, _>>()
        });
        let check = |path: &Path| -> Result<bool, String> {
            let dir = visible
                .get(path)
                .copied()
                .ok_or("File tree changed · try again")?;
            if !path.starts_with(&self.root)
                || path == self.root
                || resource_is_dir(path) != Some(dir)
                || dunce::canonicalize(path).ok().as_deref() != Some(path)
            {
                return Err("File or folder changed · refresh the Explorer".into());
            }
            Ok(dir)
        };
        let folder = if target == self.root || check(&target)? {
            target.as_path()
        } else {
            target.parent().ok_or("Missing parent folder")?
        };
        let selected = paths.iter().map(PathBuf::as_path).collect::<HashSet<_>>();
        let mut seen = HashSet::new();
        let mut reserved = HashSet::new();
        let mut ops = Vec::new();
        for p in &paths {
            if !seen.insert(p) {
                continue;
            }
            let directory = check(p)?;
            if p.ancestors().skip(1).any(|a| selected.contains(a)) {
                continue;
            }
            if folder.starts_with(p) {
                return Err("Cannot place a folder inside itself".into());
            }
            if !copy && p.parent() == Some(folder) {
                continue;
            }
            let name = p
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("Expected a UTF-8 file name")?;
            let dest = unoccupied(folder, name, directory, naming, &mut reserved)?;
            let kind = if copy { Kind::Copy } else { Kind::Move };
            let op = Operation::prepare(&self.root, kind, Some(p), &relative(&self.root, &dest))?;
            if op.target.as_ref() != Some(&dest) || op.directory != directory {
                return Err("Drop target changed".into());
            }
            ops.push(op);
        }
        if ops.is_empty() {
            return Err("No files to move or copy".into());
        }
        self.focus(Focus::Explorer);
        self.run_drop(ops, !copy && enabled("explorer.confirmDragAndDrop"))
    }
}
