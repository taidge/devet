//! History graph virtual rows. File and patch reads use the selected snapshot,
//! including when a subsequent fetch has already moved the upstream ref.
use super::*;
use git::divergence::Snapshot;

pub(super) enum Details {
    Commit(Commit),
    Range(Comparison),
    Pair(git::history::Pair),
}

impl Details {
    pub(super) fn files(&self) -> Read {
        match self {
            Self::Commit(c) => Read::Files(c.clone()),
            Self::Range(r) => Read::RangeFiles(r.clone()),
            Self::Pair(p) => Read::PairFiles(p.clone()),
        }
    }

    pub(super) fn endpoints(&self) -> String {
        match self {
            Self::Commit(c) => format!("{:.8}", c.oid),
            Self::Pair(p) => format!("{:.8} → {:.8}", p.base.oid, p.target.oid),
            Self::Range(r) => format!(
                "{} · {:.8} → {:.8}",
                r.direction.label(),
                r.base,
                r.target.oid
            ),
        }
    }

    pub(super) fn summary(&self, count: usize) -> String {
        let files = file_count(count);
        match self {
            Self::Commit(c) => format!("{files} · {:.8}", c.oid),
            Self::Pair(_) => format!("{files} · {}", self.endpoints()),
            Self::Range(r) => format!("{files} · {:.8} → {:.8}", r.base, r.target.oid),
        }
    }

    pub(super) fn title(&self, count: usize) -> String {
        let files = file_count(count);
        match self {
            Self::Commit(c) => format!(
                "{:.8} · {files}{}",
                c.oid,
                if c.merge { " · first parent" } else { "" }
            ),
            Self::Range(r) => format!("{} · {files}", r.direction.label()),
            Self::Pair(_) => format!("Compare · {files}"),
        }
    }

    pub(super) fn patch(&self, file: File) -> Read {
        match self {
            Self::Commit(c) => Read::Patch(c.clone(), file),
            Self::Range(r) => Read::RangePatch(r.clone(), file),
            Self::Pair(p) => Read::PairPatch(p.clone(), file),
        }
    }

    pub(super) fn review(&self, files: Vec<File>) -> MultiDiff {
        match self {
            Self::Commit(c) => MultiDiff::snapshot(c.clone(), files),
            Self::Range(r) => MultiDiff::comparison(r.clone(), files),
            Self::Pair(p) => MultiDiff::pair(p.clone(), files),
        }
    }
}

fn file_count(count: usize) -> String {
    if count == 1 {
        "1 file".into()
    } else {
        format!("{count} files")
    }
}

const DIRECTIONS: [Direction; 2] = [Direction::Incoming, Direction::Outgoing];

fn enabled(filter: &Filter, hidden: [bool; 2], snapshot: &Snapshot, direction: Direction) -> bool {
    let outgoing = direction == Direction::Outgoing;
    if hidden[usize::from(outgoing)] {
        return false;
    }
    match filter {
        Filter::All => true,
        Filter::Current => outgoing,
        Filter::Selected(ids) => ids.contains(if outgoing {
            &snapshot.local.id
        } else {
            &snapshot.upstream.id
        }),
    }
}

impl History {
    pub(super) fn snapshot(&self) -> Result<&Snapshot, String> {
        match &self.tracking {
            Some(Ok(Tracking::Tracked(s))) => Ok(s),
            Some(Ok(Tracking::NoUpstream)) => Err("No upstream configured for this branch".into()),
            Some(Ok(Tracking::Gone(name))) => Err(format!("Upstream unavailable · {name}")),
            Some(Ok(Tracking::Unborn)) => Err("Create the first commit to compare branches".into()),
            Some(Ok(Tracking::Detached)) => {
                Err("Detached HEAD · Switch to a branch to compare".into())
            }
            Some(Ok(Tracking::Unrelated)) => Err("No common ancestor in local history".into()),
            Some(Err(reason)) => Err(reason.clone()),
            None => Err("Refresh history to compare branches".into()),
        }
    }

    // Commit indices remain stable. Only the presentation vector contains
    // extra rows, so paging and graph-lane lookup still use commit indices.
    fn position(&self, snapshot: &Snapshot, direction: Direction) -> Option<usize> {
        let anchor = match direction {
            Direction::Incoming => &snapshot.base,
            Direction::Outgoing => &snapshot.local.oid,
        };
        self.commits.iter().position(|c| c.oid == *anchor)
    }

    pub(super) fn insert_directions(
        &self,
        rows: &mut Vec<Item>,
        filter: &Filter,
        hidden: [bool; 2],
    ) {
        let Ok(s) = self.snapshot() else { return };
        let mut nodes = vec![];
        for direction in DIRECTIONS {
            if !enabled(filter, hidden, s, direction) {
                continue;
            }
            let r = s.comparison(direction);
            if r.count == 0 {
                continue;
            }
            let Some(at) = self.position(s, direction) else {
                continue;
            };
            nodes.push((
                at,
                Item {
                    label: format!("{} · {}", direction.label(), r.count),
                    detail: format!("{} · {:.8} → {:.8}", r.target.name, r.base, r.target.oid),
                    depth: 0,
                    active: false,
                    icon: match direction {
                        Direction::Incoming => "incoming",
                        Direction::Outgoing => "outgoing",
                    }
                    .into(),
                    action: Action::Scm(Git::Divergence(self.view_id, direction)),
                },
            ));
        }
        nodes.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
        for (at, row) in nodes {
            rows.insert(at, row)
        }
    }

    pub(super) fn notice(&self, filter: &Filter, hidden: [bool; 2]) -> String {
        if let Some(current) = &self.current {
            return match current {
                Details::Commit(_) => String::new(),
                Details::Pair(_) if self.files.is_empty() => "No file changes".into(),
                Details::Pair(_) => String::new(),
                Details::Range(r) => {
                    let count = r.count;
                    let unit = if count == 1 { "commit" } else { "commits" };
                    let empty = if self.files.is_empty() {
                        " · No file changes"
                    } else {
                        ""
                    };
                    format!(
                        "{} · {count} {unit}\n{:.8} → {:.8}{empty}",
                        r.target.name, r.base, r.target.oid
                    )
                }
            };
        }
        if self.tracking.is_none() {
            return String::new();
        }
        let s = match self.snapshot() {
            Ok(s) => s,
            Err(_) if matches!(filter, Filter::Selected(_)) && self.requested.is_none() => {
                return String::new();
            }
            Err(reason) => return reason,
        };
        if !DIRECTIONS.iter().any(|&d| enabled(filter, hidden, s, d)) {
            return String::new();
        }
        if s.incoming == 0 && s.outgoing == 0 {
            return format!("Up to date with {}", s.upstream.name);
        }
        if self.older.is_some()
            && DIRECTIONS.iter().any(|&d| {
                enabled(filter, hidden, s, d)
                    && s.comparison(d).count > 0
                    && self.position(s, d).is_none()
            })
        {
            return "Load older commits to show more branch changes".into();
        }
        String::new()
    }
}

impl App {
    pub(super) fn read_history_files(
        &mut self,
        details: Details,
        auto_multi: bool,
    ) -> Result<(), String> {
        self.start_git(Job::History(details.files()))?;
        let h = self.scm.history.as_mut().ok_or("History closed")?;
        h.view_id = self.scm.id * 2;
        h.current = Some(details);
        h.auto_multi = auto_multi;
        h.files.clear();
        h.paths = Default::default();
        let ui = self.ui.scm;
        set(ui.comparison, Default::default());
        set(ui.history_tree, self.scm.history_tree);
        self.scroll_history(0);
        set(ui.history_page, None);
        set(ui.history_title, "Reading files…".into());
        set(ui.history_notice, String::new());
        set(ui.history_back, true);
        set(ui.history_rows, vec![]);
        Ok(())
    }

    pub(super) fn open_direction(
        &mut self,
        id: u64,
        direction: Direction,
        direct: Option<bool>,
    ) -> Result<(), String> {
        let h = self
            .scm
            .history
            .as_ref()
            .filter(|h| h.current.is_none() && h.view_id == id && self.panel == "scm")
            .ok_or("History changed. Select the comparison again.")?;
        let s = h.snapshot()?;
        if direct.is_none()
            && (!enabled(&self.scm.filter, self.scm.hidden_directions, s, direction)
                || h.position(s, direction).is_none())
        {
            return Err("This comparison is no longer visible".into());
        }
        let comparison = s.comparison(direction);
        if comparison.count == 0 {
            return Err(match direction {
                Direction::Incoming => "No incoming changes",
                Direction::Outgoing => "No outgoing changes",
            }
            .into());
        }
        self.read_history_files(Details::Range(comparison), direct.unwrap_or(false))?;
        if direct.is_none() {
            self.scm.history.as_mut().unwrap().graph_anchor = Some(Parent::Range(direction));
        }
        Ok(())
    }

    pub(super) fn direction_command(&mut self, cmd: &str) -> Result<(), String> {
        let outgoing = cmd.contains("Outgoing");
        let direction = DIRECTIONS[usize::from(outgoing)];
        if cmd.starts_with("gitToggle") {
            let hidden = &mut self.scm.hidden_directions[usize::from(outgoing)];
            *hidden = !*hidden;
            if *hidden && let Some(h) = &mut self.scm.history {
                h.hide_direction(direction);
            }
            let verb = if *hidden { "hidden" } else { "shown" };
            self.status(format!("{} {verb} in history", direction.label()));
            if !self.scm.busy
                || self
                    .scm
                    .history
                    .as_ref()
                    .is_some_and(|h| h.current.is_none() && !h.commits.is_empty())
            {
                self.history_rows();
            }
            return Ok(());
        }
        // Explicit commands also work when the user's graph filter hides
        // this direction. Keep that filter intact for Back to Commits.
        self.scm_cmd("gitHistory")?;
        if let Some(h) = &mut self.scm.history {
            h.requested = Some((direction, cmd.ends_with("Diff")));
        }
        Ok(())
    }

    pub(super) fn finish_direction_command(&mut self) -> bool {
        let Some(h) = self.scm.history.as_mut().filter(|h| h.tracking.is_some()) else {
            return false;
        };
        let Some((direction, multi)) = h.requested.take() else {
            return false;
        };
        let id = h.view_id;
        if self.panel != "scm" || !self.ui.palette.get_untracked().is_empty() {
            return false;
        }
        if let Err(reason) = self.open_direction(id, direction, Some(multi)) {
            self.status(reason.clone());
            set(self.ui.scm.history_notice, reason);
        }
        self.scm.busy
    }
}
