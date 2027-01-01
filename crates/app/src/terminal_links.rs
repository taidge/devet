//! Keep the destination tied to the pane, session and exact snapshot that
//! supplied the underline. A queued PTY update must never retarget a click.
use super::*;
use crate::terminal::{
    Directory, Point,
    links::{Link, Target, View},
};
use url::Url;

const STALE: &str = "Terminal output changed. Point to the link again.";
const MODIFIER: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

#[derive(Clone, Debug, PartialEq)]
pub(super) struct HotLink {
    pub(super) side: usize,
    pub(super) session: u64,
    view: View,
    frozen: bool,
    link: Link,
}

#[derive(Clone)]
pub(in crate::app) struct TerminalReview {
    origin: HotLink,
    source: LinkSource,
    point: Point,
    url: Url,
    root: PathBuf,
    focus: Focus,
}

#[derive(Clone, Copy)]
enum LinkSource {
    Pointer((f64, f64)),
    Find,
}

pub(super) fn workspace_directory(root: &Path, dir: &Path) -> Option<PathBuf> {
    let boundary = dunce::canonicalize(root).ok()?;
    checked_directory(root, &boundary, dir)
}

// OSC 7 and 633 can be emitted by any command. Exclude foreign paths
// before doing filesystem probes, then check junctions and symlinks.
fn checked_directory(root: &Path, boundary: &Path, dir: &Path) -> Option<PathBuf> {
    let subdir = dir
        .strip_prefix(root)
        .or_else(|_| dir.strip_prefix(boundary))
        .ok()?;
    if subdir
        .components()
        .any(|part| matches!(part, std::path::Component::ParentDir))
        || subdir.to_string_lossy().contains(':')
    {
        return None;
    }
    let cwd = dunce::canonicalize(boundary.join(subdir)).ok()?;
    (cwd.starts_with(boundary) && cwd.is_dir()).then_some(cwd)
}

fn resolve(root: &Path, directory: &Directory, path: &str) -> Option<PathBuf> {
    use std::path::Component;
    if path.is_empty()
        || path.starts_with(r"\\")
        || path.starts_with("//")
        || path.contains("://")
        || path.chars().any(char::is_control)
    {
        return None;
    }
    let boundary = dunce::canonicalize(root).ok()?;
    // An OSC can report an arbitrary directory. Check the lexical prefix
    // before probing it and the real target after resolving symlinks.
    let relative = |path: &Path| {
        path.strip_prefix(root)
            .or_else(|_| path.strip_prefix(&boundary))
            .ok()
            .map(Path::to_owned)
    };
    let path = Path::new(path);
    let (mut base, relative_path) = if path.is_absolute() {
        (boundary.clone(), relative(path)?)
    } else {
        let cwd = match directory {
            Directory::Launch => boundary.clone(),
            Directory::Unavailable => return None,
            Directory::Local(dir) => checked_directory(root, &boundary, dir)?,
        };
        (cwd, path.to_owned())
    };
    if relative_path.to_string_lossy().contains(':') {
        return None;
    }
    for component in relative_path.components() {
        match component {
            Component::Normal(segment) => base.push(segment),
            Component::CurDir => {}
            Component::ParentDir => {
                // Resolve the directory before '..' so a link through a
                // junction cannot silently step outside the workspace.
                base = dunce::canonicalize(base).ok()?;
                if !base.starts_with(&boundary) || !base.is_dir() || base == boundary {
                    return None;
                }
                base.pop();
            }
            _ => return None,
        }
    }
    let file = dunce::canonicalize(base).ok()?;
    (file.starts_with(boundary) && file.is_file()).then_some(file)
}

impl App {
    fn terminal_link_cell(&self, side: usize, source: LinkSource) -> Option<(View, Point)> {
        self.visible_terminal_index(side)?;
        let pane = self.ui.tools.panes.get(side)?;
        match source {
            LinkSource::Pointer(pointer) => {
                if self.over_terminal_sticky(side, pointer) {
                    return None;
                }
                pane.link_cell(self.bottom.bounds[side], pointer)
            }
            LinkSource::Find => {
                if self.bottom.side() != side || self.bottom.selection.is_some() {
                    return None;
                }
                let view = pane.link_view();
                let tab = self.bottom.current()?;
                let (hits, index) = tab.find.highlights(view.revision);
                let hit = hits.get(index?)?;
                Some((view, hit.start))
            }
        }
    }

    // The active pane may display a selection frozen before the latest PTY
    // output. Consult that buffer even if the live terminal is still printing.
    fn terminal_link_at(&mut self, side: usize, source: LinkSource) -> Option<(HotLink, Point)> {
        let (view, point) = self.terminal_link_cell(side, source)?;
        let index = self.bottom.visible(side)?;
        let tab = &self.bottom.tabs[index];
        let frozen = index == self.bottom.active && self.bottom.selection.is_some();
        let mut link = if frozen {
            self.bottom.selection.as_mut()?.link_at(view, point)?
        } else {
            tab.term.source().link_at(view, point)?
        };
        if let Target::File { path, .. } = &mut link.target {
            let row = link.hit.start.0;
            let directory = if frozen {
                self.bottom.selection.as_ref()?.directory_at(row)?
            } else {
                // A title, directory or output change between the two reads
                // invalidates the viewport instead of retargeting this link.
                tab.term.source().directory_at(view, row)?
            };
            let directory = if directory == Directory::Launch && tab.launch_dir != tab.root {
                Directory::Local(tab.launch_dir.clone().into())
            } else {
                directory
            };
            *path = resolve(&tab.root, &directory, path.to_str()?)?;
        }
        Some((
            HotLink {
                side,
                session: tab.id,
                view,
                frozen,
                link,
            },
            point,
        ))
    }

    pub(in crate::app) fn clear_terminal_hint(&self) {
        if let Some(hot) = &self.bottom.hot_link {
            self.ui.tools.panes[hot.side].show_link(None);
        }
    }

    pub(in crate::app) fn hover_terminal_link(
        &mut self,
        point: Option<(usize, (f64, f64))>,
    ) -> bool {
        let Some((side, pointer)) = point.filter(|&(side, point)| {
            self.ui.palette.get_untracked().is_empty() && !self.over_terminal_sticky(side, point)
        }) else {
            self.clear_terminal_hint();
            self.bottom.hot_link = None;
            return false;
        };
        // Avoid re-parsing and probing the filesystem on every mouse pixel.
        if let Some(hot) = &self.bottom.hot_link
            && hot.side == side
            && self
                .visible_terminal_index(side)
                .is_some_and(|i| self.bottom.tabs[i].id == hot.session)
            && let Some(pane) = self.ui.tools.panes.get(side)
            && pane.link_hit() == Some(hot.link.hit)
            && let Some((view, pos)) = pane.link_cell(self.bottom.bounds[side], pointer)
            && view == hot.view
            && (hot.link.hit.start..hot.link.hit.end).contains(&pos)
        {
            return true;
        }
        let candidate = self.terminal_link_at(side, LinkSource::Pointer(pointer));
        self.clear_terminal_hint();
        self.bottom.hot_link = None;
        let Some((hot, cell)) = candidate else {
            return false;
        };
        let label = match &hot.link.target {
            Target::Web(raw) => {
                let Ok(url) = services::checked_web_url(raw) else {
                    return false;
                };
                url.to_string()
            }
            Target::File { path, line, column } => {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                format!("{name}:{line}:{column}")
            }
        };
        self.ui.tools.panes[side].show_link(Some((
            hot.link.hit,
            cell,
            format!("{MODIFIER}+Click to open · {label}"),
        )));
        self.bottom.hot_link = Some(hot);
        true
    }

    pub(in crate::app) fn follow_terminal_link(
        &mut self,
        side: usize,
        pointer: (f64, f64),
    ) -> Result<(), String> {
        self.activate_terminal_link(side, LinkSource::Pointer(pointer))
    }

    pub(in crate::app) fn follow_terminal_match(&mut self) -> Result<(), String> {
        self.activate_terminal_link(self.bottom.side(), LinkSource::Find)
    }

    fn activate_terminal_link(&mut self, side: usize, source: LinkSource) -> Result<(), String> {
        if !self.ui.palette.get_untracked().is_empty() || self.review.is_some() {
            return Err("Close the current dialog first.".into());
        }
        self.clear_terminal_hint();
        let previous = self.bottom.hot_link.take();
        let (origin, point) = self
            .terminal_link_at(side, source)
            .ok_or("No current terminal link here")?;
        if matches!(source, LinkSource::Pointer(_))
            && let Some(old) = previous
            && old.side == side
            && old != origin
        {
            return Err(STALE.into());
        }
        match &origin.link.target {
            Target::File { path, line, column } => self.open(path.clone(), Some((*line, *column))),
            Target::Web(raw) => {
                let url = services::checked_web_url(raw)?;
                let body = format!("Open in default browser\n{}", url.as_str());
                let plan = TerminalReview {
                    origin,
                    source,
                    point,
                    url,
                    root: self.root.clone(),
                    focus: self.focus,
                };
                self.review(Review::TerminalLink(plan), "Open link", body);
                Ok(())
            }
        }
    }

    pub(super) fn terminal_review_current(&self, plan: &TerminalReview) -> bool {
        let hot = &plan.origin;
        let side = hot.side;
        if self.root != plan.root
            || self.terminal_link_cell(side, plan.source) != Some((hot.view, plan.point))
        {
            return false;
        }
        let Some(index) = self.bottom.visible(side) else {
            return false;
        };
        let tab = &self.bottom.tabs[index];
        if tab.id != hot.session {
            return false;
        }
        if index == self.bottom.active
            && let Some(sel) = self.bottom.selection.as_ref()
        {
            hot.frozen && View::from(&sel.frame) == hot.view
        } else {
            !hot.frozen && tab.term.revision() == hot.view.revision
        }
    }

    pub(in crate::app) fn terminal_review_focus(&self, plan: &TerminalReview) -> Focus {
        if self.active_terminal_visible() && matches!(plan.focus, Focus::Terminal | Focus::TermFind)
        {
            plan.focus
        } else if self.diff_open() {
            Focus::Diff
        } else {
            Focus::Code
        }
    }

    pub(in crate::app) fn open_reviewed_terminal_link(
        &mut self,
        plan: TerminalReview,
    ) -> Result<(), String> {
        if !self.terminal_review_current(&plan)
            || !self
                .terminal_link_at(plan.origin.side, plan.source)
                .is_some_and(|(link, point)| link == plan.origin && point == plan.point)
        {
            return Err(STALE.into());
        }
        services::open_browser(&plan.url)?;
        self.status("Opened link in default browser");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_are_confined_to_the_launch_directory() {
        let resolve = |root: &Path, path: &str| resolve(root, &Directory::Launch, path);
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("demo");
        std::fs::create_dir(&root).unwrap();
        for p in [&root as &Path, temp.path()] {
            std::fs::write(p.join("file.rs"), "ok").unwrap();
        }
        assert!(resolve(&root, "file.rs").is_some());
        assert!(resolve(&root, root.join("file.rs").to_str().unwrap()).is_some());
        assert!(resolve(&root, temp.path().join("file.rs").to_str().unwrap()).is_none());
        assert!(resolve(&root, "file.rs::$DATA").is_none());
        assert!(resolve(&root, "//server/share").is_none());
        assert!(resolve(&root, "https://example.org/").is_none());
        assert!(resolve(&root, "../file.rs").is_none());
        assert!(resolve(&root, r"\\remote\share").is_none());
        assert!(resolve(&root, ".").is_none());
    }

    #[test]
    fn parent_links_can_reach_siblings_but_never_escape_the_launch_root() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("project");
        let sub = root.join("nested");
        std::fs::create_dir_all(&sub).unwrap();
        let file = root.join("file.rs");
        std::fs::write(&file, "test").unwrap();
        std::fs::write(temp.path().join("file.rs"), "outside").unwrap();
        let cwd = Directory::Local(Arc::new(sub));
        assert_eq!(
            resolve(&root, &cwd, "../file.rs"),
            dunce::canonicalize(&file).ok()
        );
        assert!(resolve(&root, &cwd, "../../file.rs").is_none());
        assert!(resolve(&root, &cwd, "file.rs").is_none());
        assert!(resolve(&root, &Directory::Unavailable, "file.rs").is_none());
        assert!(resolve(&root, &Directory::Unavailable, file.to_str().unwrap()).is_some());
        let outside = Directory::Local(Arc::new(temp.path().to_owned()));
        assert!(resolve(&root, &outside, "project/file.rs").is_none());
    }
}
