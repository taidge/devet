//! Follow a rename only if both a source event and the object's identity
//! agree. A second stat at dispatch protects against queued, obsolete batches.
use super::*;
use std::{
    collections::{BTreeMap, HashSet},
    sync::{Arc, OnceLock},
    time::{Duration, Instant},
};
use workspace::FileIdentity;

#[derive(Clone)]
struct Observed {
    path: PathBuf,
    since: Instant,
}

type Index = HashMap<FileIdentity, Observed>;

fn observe(root: &Path, path: &Path, index: &mut Index) {
    for item in path.ancestors().take_while(|p| *p != root) {
        let Some(identity) = FileIdentity::read(root, item) else {
            break;
        };
        if index.contains_key(&identity) {
            break;
        }
        index.insert(
            identity,
            Observed {
                path: item.to_owned(),
                since: Instant::now(),
            },
        );
    }
}

struct Binding {
    path: PathBuf,
    file: Option<FileIdentity>,
    objects: Index,
}

impl Binding {
    fn read(root: &Path, path: &Path) -> Self {
        let mut objects = Index::new();
        observe(root, path, &mut objects);
        let file = objects.keys().copied().find(|id| !id.directory);
        Self {
            path: path.to_owned(),
            file,
            objects,
        }
    }
}

#[derive(Default)]
pub(super) struct Tracker {
    root: PathBuf,
    open: HashMap<u64, Binding>,
    // Only a successful reload following a structural notification should
    // rebind a replaced inode. Focus checks can precede rename delivery.
    replaced: HashSet<u64>,
    sources: BTreeMap<PathBuf, (Instant, bool)>,
    forgotten: HashMap<PathBuf, Instant>,
    archive: Arc<OnceLock<Index>>,
    building: Arc<OnceLock<Index>>,
}

impl Tracker {
    pub(super) fn saved(&mut self, id: u64) {
        self.replaced.remove(&id);
        if let Some(binding) = self.open.get_mut(&id) {
            *binding = Binding::read(&self.root, &binding.path);
        }
    }

    pub(super) fn loaded(&mut self, id: u64) {
        if self.replaced.remove(&id)
            && let Some(binding) = self.open.get_mut(&id)
            && let Some(file) = FileIdentity::read(&self.root, &binding.path)
            && Some(file) != binding.file
        {
            *binding = Binding::read(&self.root, &binding.path);
        }
    }

    fn history(&self) -> Option<&Index> {
        self.building.get().or_else(|| self.archive.get())
    }

    fn observe_history(&mut self, root: PathBuf, files: Vec<PathBuf>) {
        // Publishing a new list is constant time on the UI thread. A later
        // request or workspace switch drops the previous worker's weak sink.
        if self.building.get().is_some() {
            self.archive = self.building.clone();
        }
        self.building = Arc::default();
        let sink = Arc::downgrade(&self.building);
        thread::spawn(move || {
            let mut index = Index::new();
            for file in files {
                if sink.strong_count() == 0 {
                    return;
                }
                observe(&root, &file, &mut index);
            }
            if let Some(sink) = sink.upgrade() {
                let _ = sink.set(index);
            }
        });
    }

    fn candidate(&self, to: &Path, identity: FileIdentity) -> Option<Move> {
        let source = self
            .open
            .values()
            .find_map(|entry| entry.objects.get(&identity))
            .or_else(|| self.history()?.get(&identity))?;
        if source.path == to
            || source
                .path
                .ancestors()
                .any(|p| self.forgotten.get(p).is_some_and(|at| source.since <= *at))
        {
            return None;
        }
        // An ancestor event can also vouch for a child independently
        // renamed during the same move, even if the old parent is gone.
        let &(_, named) = source
            .path
            .ancestors()
            .filter_map(|p| self.sources.get(p))
            .find(|(at, _)| source.since <= *at)?;
        if !named && !identity.has_birth_time() {
            return None;
        }
        Some(Move {
            from: source.path.clone(),
            to: to.to_owned(),
            identity,
            named,
        })
    }

    fn candidates(&mut self, batch: &workspace::DiskEvents) -> Vec<Move> {
        if batch.rescan {
            self.sources.clear();
        }
        if batch.structure {
            for (&id, binding) in &self.open {
                if batch.rescan || batch.paths.contains(&binding.path) {
                    self.replaced.insert(id);
                }
            }
        }
        // Inotify and ReadDirectoryChangesW sometimes split one move over
        // adjacent notification batches. Never retain unbounded old names.
        self.sources
            .retain(|_, (at, _)| at.elapsed() < Duration::from_secs(2));
        if self.sources.len() + batch.renames.sources().len() > 1024 {
            self.sources.clear();
        }
        self.sources.extend(batch.renames.sources().clone());
        let mut result: Vec<_> = batch
            .renames
            .targets()
            .iter()
            .filter_map(|(to, identity)| self.candidate(to, *identity))
            .collect();
        // A child renamed just before its parent may have been reported at
        // the intermediate (now absent) location. Translate that suffix only
        // beneath an identified parent, then verify the child's own ID.
        let mut unresolved: Vec<_> = batch.renames.unresolved().iter().collect();
        unresolved.sort_by_key(|p| p.components().count());
        for path in unresolved {
            let Some(parent) = result
                .iter()
                .filter(|m| m.identity.directory && path.starts_with(&m.from) && path != &m.from)
                .max_by_key(|m| m.from.components().count())
            else {
                continue;
            };
            let to = parent.to.join(path.strip_prefix(&parent.from).unwrap());
            if let Some(id) = FileIdentity::read(&self.root, &to)
                && !result.iter().any(|m| m.identity == id)
                && let Some(item) = self.candidate(&to, id)
            {
                result.push(item);
            }
        }
        // Independently renamed children first. An unchanged suffix travels
        // with its parent so expanded state and history move together.
        result.sort_by_key(|m| std::cmp::Reverse(m.from.components().count()));
        let mut plan: Vec<Move> = Vec::new();
        for item in result.into_iter().rev() {
            if !plan.iter().any(|parent| {
                parent.identity.directory
                    && item
                        .from
                        .strip_prefix(&parent.from)
                        .is_ok_and(|suffix| parent.to.join(suffix) == item.to)
            }) {
                plan.push(item);
            }
        }
        plan.reverse();
        plan
    }
}

struct Move {
    from: PathBuf,
    to: PathBuf,
    identity: FileIdentity,
    named: bool,
}

impl Move {
    fn valid(&self, app: &App) -> bool {
        if FileIdentity::read(&app.root, &self.to) != Some(self.identity) {
            return false;
        }
        match self.from.try_exists() {
            Ok(false) => {}
            Ok(true) if self.named => {
                // A new object may already occupy the original name. The
                // same object must not still exist there as a second link.
                if FileIdentity::read(&app.root, &self.from) == Some(self.identity)
                    && !(cfg!(windows)
                        && self
                            .from
                            .as_os_str()
                            .eq_ignore_ascii_case(self.to.as_os_str()))
                {
                    return false;
                }
            }
            _ => return false,
        }
        for doc in &app.tabs.docs {
            let Some(path) = doc.path.as_deref() else {
                continue;
            };
            let Ok(tail) = path.strip_prefix(&self.from) else {
                continue;
            };
            let Some(old) = app
                .disk
                .moves
                .open
                .get(&doc.id)
                .filter(|old| old.path == path)
                .and_then(|binding| binding.file)
            else {
                return false;
            };
            let target = if tail.as_os_str().is_empty() {
                self.to.clone()
            } else {
                self.to.join(tail)
            };
            if FileIdentity::read(&app.root, &target) != Some(old)
                || app.tabs.find_path(&target).is_some_and(|id| id != doc.id)
            {
                return false;
            }
        }
        true
    }
}

impl App {
    pub(in crate::app) fn forget_disk_move(&mut self, from: &Path) {
        let tracker = &mut self.disk.moves;
        tracker.sources.remove(from);
        // A local move may finish before the worker has replaced its old
        // archive index. Delayed events must not relocate that history twice.
        if tracker.forgotten.len() >= 1024 {
            tracker
                .forgotten
                .retain(|_, at| at.elapsed() < Duration::from_secs(5));
        }
        tracker.forgotten.insert(from.to_owned(), Instant::now());
    }

    pub(in crate::app) fn sync_disk_paths(&mut self) {
        let tracker = &mut self.disk.moves;
        tracker.root.clone_from(&self.root);
        let mut open = std::mem::take(&mut tracker.open);
        for doc in &self.tabs.docs {
            let Some(path) = doc.path.as_ref().filter(|p| p.starts_with(&self.root)) else {
                continue;
            };
            let binding = open
                .remove(&doc.id)
                .filter(|entry| entry.path == *path)
                .unwrap_or_else(|| Binding::read(&self.root, path));
            tracker.open.insert(doc.id, binding);
        }
        tracker.replaced.retain(|id| tracker.open.contains_key(id));
    }

    pub(in crate::app) fn track_history_paths(&mut self, paths: Vec<PathBuf>) {
        self.disk.moves.observe_history(self.root.clone(), paths);
    }

    #[cfg(test)]
    pub(in crate::app) fn history_path_tracked(&self, path: &Path) -> bool {
        self.disk
            .moves
            .history()
            .is_some_and(|index| index.values().any(|entry| entry.path == path))
    }

    pub(super) fn follow_moves(&mut self, batch: &workspace::DiskEvents) -> bool {
        let mut moved = false;
        for item in self.disk.moves.candidates(batch) {
            if !item.valid(self)
                || !self.external_move(&item.from, &item.to, item.identity.directory)
            {
                continue;
            }
            moved = true;
        }
        if moved {
            self.disk.sequence += 1;
        }
        moved
    }
}
