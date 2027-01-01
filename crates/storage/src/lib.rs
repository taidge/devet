//! Per-user navigation state. Never store document contents or launch commands.
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::BTreeMap,
    env, fs, io,
    io::{BufWriter, Read, Seek, Write},
    path::{Component, Path, PathBuf},
};

const SESSION_BYTES: u64 = 2 * 1024 * 1024;
pub mod local_history;
pub mod recent;
pub mod terminal;
mod watches;
pub use devet_watch::{MAX_WATCHES, WATCH_BYTES, WatchEntry};

const MESSAGE_BYTES: usize = 256 * 1024;
const MESSAGE_ENTRIES: usize = 100; // Includes the current draft.
mod search_history;
pub use search_history::SearchHistory;
mod console_filter;
pub use console_filter::ConsoleFilter;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct View {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
    pub top: usize,
    pub left: usize,
    /// Old sessions stored "wrap: true" for an explicit Alt+Z.
    /// With neither flag, follow the workspace and language defaults.
    pub wrap: bool,
    pub wrap_disabled: bool,
    pub top_byte_in_line: usize,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Breakpoint {
    pub column: Option<usize>,
    pub point_id: u64,
    pub triggered_by: Option<u64>,
    pub path: PathBuf,
    pub line: usize,
    pub disabled: bool,
    pub condition: String,
    pub hit_condition: String,
    pub log_message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct FunctionBreakpoint {
    pub name: String,
    pub condition: String,
    pub hit_condition: String,
    pub enabled: bool,
}

impl Default for FunctionBreakpoint {
    fn default() -> Self {
        Self {
            name: String::new(),
            condition: String::new(),
            hit_condition: String::new(),
            enabled: true,
        }
    }
}

impl FunctionBreakpoint {
    pub fn valid(&self) -> bool {
        !self.name.trim().is_empty()
            && self.name == self.name.trim()
            && [&self.name, &self.condition, &self.hit_condition]
                .into_iter()
                .all(|s| s.len() <= 4096 && !s.contains(['\0', '\r', '\n']))
            && (self.hit_condition.is_empty()
                || self.hit_condition.parse::<u32>().is_ok_and(|n| n > 0))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ChangeView {
    pub tree: bool,
    pub full_folders: bool,
    pub sort: u8,
    /// Worktree, change group and relative folder. An empty path means the group itself.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub folded: Vec<(PathBuf, u8, PathBuf)>,
}

#[derive(Clone, Copy, Debug, Default, Hash, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct MergeLayout {
    pub show_automatic: bool,
    pub columns: bool,
    pub show_base: bool,
    pub base_center: bool,
}

/// Ignore a local zoom override after the workspace changes its base font.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TerminalFont {
    pub base: serde_json::Number,
    pub size: serde_json::Number,
}

/// The absence of an explicit workspace setting differs from an explicit
/// true. A newly specified setting supersedes the saved local toggle.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TerminalStickyScroll {
    pub configured: Option<bool>,
    pub enabled: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Session {
    /// Order and identity are independent of the expression text.
    #[serde(
        default,
        deserialize_with = "watches::read",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub watch_expressions: Vec<WatchEntry>,
    #[serde(skip_serializing_if = "ConsoleFilter::is_empty")]
    pub console_filter: ConsoleFilter,
    #[serde(skip_serializing_if = "SearchHistory::is_empty")]
    pub search_history: SearchHistory,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_editor_config: Option<devet_search_document::Config>,
    pub terminal_paste_never: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_font: Option<TerminalFont>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_sticky_scroll: Option<TerminalStickyScroll>,
    /// Save the user's choice only. Profile arguments and environment
    /// values must never become part of a workspace snapshot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_profile: Option<String>,
    pub merge_layout: MergeLayout,
    pub root: PathBuf,
    pub tabs: Vec<View>,
    pub active: Option<PathBuf>,
    pub peer: Option<View>,
    pub right: bool,
    pub collapsed: bool,
    pub minimap_hidden: bool,
    pub inlays_hidden: bool,
    pub lenses_hidden: bool,
    pub links_hidden: bool,
    pub problem_table: bool,
    pub problem_by_position: bool,
    pub problems_active_file: bool,
    pub problem_hidden: [bool; 3],
    pub outline_open: bool,
    pub outline_sort: u8,
    pub outline_follow: bool,
    pub outline_highlight_only: bool,
    pub outline_literal: bool,
    pub sticky_hidden: bool,
    pub debug_values_hidden: bool,
    pub outgoing_calls: bool,
    pub supertypes: bool,
    /// Reference preview height in rows and source width in thousandths.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference_layout: Option<(u8, u16)>,
    pub linked_auto: bool,
    pub skip_subwords: bool,
    pub skip_whitespace: bool,
    /// None shows all references, an empty list follows HEAD, otherwise
    /// entries are fully qualified Git references (no object IDs).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub history_refs: Option<Vec<String>>,
    /// Saved paths are hints only. The SCM must rediscover them locally.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_repository: Option<PathBuf>,
    pub git_sort_name: bool,
    pub git_hidden_directions: [bool; 2],
    /// Workspaces saved before this preference load older commits on scroll.
    pub git_manual_history: bool,
    pub git_overview: bool,
    /// An empty list follows all discovered repositories.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub git_visible: Vec<PathBuf>,
    /// The group is absent when the entire repository is folded.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub git_overview_folds: Vec<(PathBuf, Option<u8>)>,
    pub git_changes: ChangeView,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub git_history: BTreeMap<PathBuf, Vec<String>>,
    /// Opt-in per workspace. Each worktree stores oldest first, draft last.
    /// An empty map means enabled. None omits the field and all messages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_messages: Option<BTreeMap<PathBuf, Vec<String>>>,
    pub breakpoints: BTreeMap<PathBuf, Vec<usize>>,
    #[serde(default)]
    pub breakpoints_muted: bool,
    #[serde(default)]
    pub hide_inline_candidates: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub breakpoint_settings: Vec<Breakpoint>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub function_breakpoints: Vec<FunctionBreakpoint>,
}
#[derive(Clone, Debug)]
pub struct Store(PathBuf);

fn valid_search_config(c: &devet_search_document::Config) -> bool {
    c.context <= 1000
        && [&c.query, &c.include, &c.exclude]
            .iter()
            .all(|s| s.len() <= 4096 && !s.contains('\0'))
}

fn valid(p: &Path) -> bool {
    !p.as_os_str().is_empty() && p.components().all(|c| matches!(c, Component::Normal(_)))
}

fn bounded_messages(
    messages: &BTreeMap<PathBuf, Vec<String>>,
    budget: usize,
) -> BTreeMap<PathBuf, Vec<String>> {
    // Count escaped JSON, including quotes and punctuation. Reserve room for
    // drafts first, then distribute history newest-first across worktrees.
    let size = |s: &str| serde_json::to_vec(s).expect("JSON string").len();
    let valid_message = |s: &str| s.len() <= 4096 && !s.contains('\0');
    let mut remaining = budget.saturating_sub(2); // {}
    let mut groups = Vec::new();
    for (root, values) in messages {
        if groups.len() == 64 {
            break;
        }
        let (Some(path), Some((draft, history))) = (root.to_str(), values.split_last()) else {
            continue;
        };
        if !root.is_absolute()
            || !valid_message(path)
            || root.components().any(|part| part == Component::ParentDir)
        {
            continue;
        }
        let overhead = size(path) + 3 + usize::from(!groups.is_empty()); // :[] and separator
        if remaining < overhead + 2 {
            continue;
        }
        remaining -= overhead;
        let draft = if valid_message(draft) && size(draft) <= remaining {
            draft.clone()
        } else {
            // Never promote the last committed message into a missing draft.
            String::new()
        };
        remaining -= size(&draft);
        let older = history
            .iter()
            .rev()
            .filter(|s| valid_message(s) && !s.trim().is_empty());
        groups.push((root, older, vec![draft]));
    }
    for level in 1..MESSAGE_ENTRIES {
        let mut added = false;
        for (_, older, kept) in &mut groups {
            if kept.len() == level
                && let Some(s) = older.next()
            {
                let cost = 1 + size(s);
                if cost <= remaining {
                    remaining -= cost;
                    kept.push(s.clone());
                    added = true;
                }
            }
        }
        if !added {
            break;
        }
    }
    groups
        .into_iter()
        .map(|(root, _, mut kept)| {
            kept.reverse();
            (root.clone(), kept)
        })
        .collect()
}

impl Store {
    pub fn at(directory: PathBuf) -> Self {
        Self(directory)
    }
    pub fn user() -> Option<Self> {
        if env::var_os("DEVET_SESSION").as_deref() == Some(std::ffi::OsStr::new("off")) {
            return None;
        }
        Self::user_directory().map(|d| Self(d.join("sessions")))
    }
    pub fn user_directory() -> Option<PathBuf> {
        let base = if cfg!(windows) {
            env::var_os("LOCALAPPDATA").map(PathBuf::from)
        } else if cfg!(target_os = "macos") {
            env::home_dir().map(|h| h.join("Library/Application Support"))
        } else {
            env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .or_else(|| env::home_dir().map(|h| h.join(".local/state")))
        }?;
        base.is_absolute().then(|| base.join("Devet"))
    }

    // Filename only. Verify the stored workspace on read as well.
    fn file(&self, root: &Path) -> PathBuf {
        let mut key = 0xcbf29ce484222325u64;
        for b in root.as_os_str().as_encoded_bytes() {
            key = (key ^ u64::from(*b)).wrapping_mul(0x100000001b3);
        }
        self.0.join(format!("{key:016x}.json"))
    }
    fn read(file: &Path) -> Option<Session> {
        let bytes = read_from_limited(file)?;
        let mut state: Session = serde_json::from_slice(&bytes).ok()?;
        if !state.root.is_absolute() {
            return None;
        }
        state.console_filter = state.console_filter.cleaned();
        state.search_history.clean();
        state.search_editor_config = state.search_editor_config.filter(valid_search_config);
        if let Some(messages) = &state.git_messages {
            state.git_messages = Some(bounded_messages(messages, MESSAGE_BYTES));
        }
        state.tabs.retain(|v| valid(&v.path));
        state.git_changes.folded.retain(|(root, group, path)| {
            root.is_absolute() && *group < 3 && (path.as_os_str().is_empty() || valid(path))
        });
        state.git_changes.folded.truncate(1024);
        state.git_visible.retain(|root| root.is_absolute());
        state.git_visible.truncate(64);
        state
            .git_overview_folds
            .retain(|(root, group)| root.is_absolute() && group.is_none_or(|n| n < 3));
        state.git_overview_folds.truncate(256);
        state.tabs.truncate(100);
        state.active = state.active.filter(|p| valid(p));
        state.peer = state.peer.filter(|v| valid(&v.path));
        state.breakpoints.retain(|p, lines| {
            lines.retain(|line| *line > 0);
            lines.sort_unstable();
            lines.dedup();
            valid(p) && !lines.is_empty()
        });
        state.breakpoint_settings.retain(|b| {
            (match b.column {
                Some(c) => valid(&b.path) && b.line > 0 && c > 0,
                None => state
                    .breakpoints
                    .get(&b.path)
                    .is_some_and(|lines| lines.binary_search(&b.line).is_ok()),
            }) && [&b.condition, &b.hit_condition, &b.log_message]
                .iter()
                .all(|s| !s.contains(['\0', '\n', '\r']))
        });
        let mut names = std::collections::HashSet::new();
        state
            .function_breakpoints
            .retain(|point| point.valid() && names.insert(point.name.clone()));
        Some(state)
    }
    pub fn load(&self, root: &Path) -> Option<Session> {
        Self::read(&self.file(root)).filter(|s| s.root == root)
    }

    pub fn save(&self, session: &Session) -> io::Result<()> {
        // Escaped filters can otherwise issue one filesystem write per character.
        fn write(file: &mut fs::File, state: &Session) -> io::Result<u64> {
            file.rewind()?;
            file.set_len(0)?;
            let mut writer = BufWriter::new(file);
            serde_json::to_writer(&mut writer, state)?;
            writer.flush()?;
            Ok(writer.get_ref().metadata()?.len())
        }

        fs::create_dir_all(&self.0)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        let mut state = Cow::Borrowed(session);
        if let Some(watches) = watches::clean(&session.watch_expressions) {
            state.to_mut().watch_expressions = watches;
        }
        if session
            .search_editor_config
            .as_ref()
            .is_some_and(|c| !valid_search_config(c))
        {
            state.to_mut().search_editor_config = None;
        }
        let mut searches = session.search_history.clone();
        searches.clean();
        if searches != session.search_history {
            state.to_mut().search_history = searches;
        }
        let filter = session.console_filter.cleaned();
        if filter != session.console_filter {
            state.to_mut().console_filter = filter;
        }
        if let Some(messages) = &session.git_messages {
            let clean = bounded_messages(messages, MESSAGE_BYTES);
            if &clean != messages {
                state.to_mut().git_messages = Some(clean);
            }
        }
        let mut size = write(tmp.as_file_mut(), &state)?;
        if size > SESSION_BYTES && state.search_editor_config.is_some() {
            state.to_mut().search_editor_config = None;
            size = write(tmp.as_file_mut(), &state)?;
        }
        if size > SESSION_BYTES && !state.search_history.is_empty() {
            // Preserve existing workspace state before optional query history.
            state
                .to_mut()
                .search_history
                .reduce_by(size - SESSION_BYTES)?;
            size = write(tmp.as_file_mut(), &state)?;
        }
        if size > SESSION_BYTES && !state.watch_expressions.is_empty() {
            // Keep the largest complete prefix that fits, accounting for JSON
            // escapes and list separators, without serializing the whole session
            // once per expression.
            let mut excess = size - SESSION_BYTES;
            let watches = &mut state.to_mut().watch_expressions;
            while excess > 0
                && let Some(last) = watches.pop()
            {
                excess = excess.saturating_sub(serde_json::to_vec(&last)?.len() as u64 + 1);
            }
            size = write(tmp.as_file_mut(), &state)?;
        }
        if size > SESSION_BYTES
            && let Some(messages) = &state.git_messages
        {
            let available = serde_json::to_vec(messages)?
                .len()
                .saturating_sub((size - SESSION_BYTES) as usize);
            // Even an empty map records the opt-in. If the field alone would
            // overflow an existing session, fall back to disabled for safety.
            let reduced = (available >= 2).then(|| bounded_messages(messages, available));
            state.to_mut().git_messages = reduced;
            size = write(tmp.as_file_mut(), &state)?;
        }
        if size > SESSION_BYTES && !state.console_filter.is_empty() {
            // The filter is optional. Prefer losing old queries over losing
            // the entire workspace update when the JSON budget is tight.
            state
                .to_mut()
                .console_filter
                .reduce_by(size - SESSION_BYTES)?;
            size = write(tmp.as_file_mut(), &state)?;
        }
        if size > SESSION_BYTES {
            return Err(io::Error::other("session too large"));
        }
        tmp.as_file().sync_all()?;
        persist_session(tmp, &self.file(&session.root), std::thread::sleep)
    }
    /// Profile-wide preference, independent of the workspace MRU and sessions.
    pub fn refactor_by_type(&self) -> bool {
        read_from_limited(&self.0.join("refactor-preview.group")).as_deref() == Some(b"type")
    }

    pub fn save_refactor_grouping(&self, by_type: bool) -> io::Result<()> {
        fs::create_dir_all(&self.0)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        tmp.write_all(if by_type { b"type" } else { b"file" })?;
        tmp.as_file().sync_all()?;
        persist_session(
            tmp,
            &self.0.join("refactor-preview.group"),
            std::thread::sleep,
        )
    }

    pub fn recent(&self) -> Vec<PathBuf> {
        let mut files: Vec<_> = fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let p = entry.path();
                if p.extension()? != "json"
                    || p.file_name()?.to_str()?.ends_with(".terminals.json")
                    || !entry.file_type().ok()?.is_file()
                {
                    return None;
                }
                Some((entry.metadata().ok()?.modified().ok()?, p))
            })
            .collect();
        files.sort_by(|a, b| b.0.cmp(&a.0));
        files
            .iter()
            .take(40)
            .filter_map(|(_, f)| Self::read(f).map(|s| s.root))
            .take(20)
            .collect()
    }
}

// Windows readers can briefly deny delete sharing. Retain the synced
// temporary file for each retry so a failed replace leaves the old session intact.
fn persist_session(
    mut tmp: tempfile::NamedTempFile,
    path: &Path,
    mut wait: impl FnMut(std::time::Duration),
) -> io::Result<()> {
    let mut delays = [4, 12, 32].into_iter();
    loop {
        let Err(failed) = tmp.persist(path) else {
            return Ok(());
        };
        if cfg!(windows)
            && matches!(failed.error.raw_os_error(), Some(5 | 32 | 33))
            && let Some(ms) = delays.next()
        {
            tmp = failed.file;
            wait(std::time::Duration::from_millis(ms));
        } else {
            return Err(failed.error);
        }
    }
}

fn read_from_limited(path: &Path) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(SESSION_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 <= SESSION_BYTES).then_some(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn session_replace_retries_a_reader_and_preserves_the_old_file_on_timeout() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.json");
        fs::write(&path, b"old").unwrap();
        let pending = || {
            let mut tmp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
            tmp.write_all(b"updated").unwrap();
            tmp
        };
        let mut reader = Some(
            fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&path)
                .unwrap(),
        );
        let mut waits = Vec::new();
        assert!(persist_session(pending(), &path, |delay| waits.push(delay.as_millis())).is_err());
        assert_eq!(waits, [4, 12, 32]);
        assert_eq!(fs::read(&path).unwrap(), b"old");
        persist_session(pending(), &path, |_| drop(reader.take())).unwrap();
        assert!(reader.is_none());
        assert_eq!(fs::read(&path).unwrap(), b"updated");
    }

    #[test]
    fn git_messages_are_opt_in_and_disabling_removes_the_field() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = Store::at(root.to_owned());
        let file = store.file(root);
        fs::write(
            &file,
            serde_json::to_vec(&serde_json::json!({"root":root})).unwrap(),
        )
        .unwrap();
        let mut state = store.load(root).unwrap();
        assert_eq!(state.git_messages, None);
        state.git_messages = Some(BTreeMap::new());
        store.save(&state).unwrap();
        assert_eq!(
            store.load(root).unwrap().git_messages,
            Some(BTreeMap::new())
        );
        state.git_messages = Some(BTreeMap::from([(
            root.join("repo"),
            vec!["private subject\n\nbody".into(), String::new()],
        )]));
        store.save(&state).unwrap();
        assert_eq!(store.load(root).unwrap().git_messages, state.git_messages);
        state.git_messages = None;
        store.save(&state).unwrap();
        let json = fs::read_to_string(file).unwrap();
        assert!(!json.contains("git_messages") && !json.contains("private subject"));
    }

    #[test]
    fn watch_lists_filter_whole_expressions_on_save_and_restore() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().to_owned());
        let root = dir.path();
        let mut legacy = vec![
            " x ".into(),
            "x".into(),
            "bad\0data".into(),
            " ".into(),
            "计".repeat(WATCH_BYTES / 3 + 1),
            "a\n + b".into(),
        ];
        legacy.extend((0..140).map(|i| format!("v{i}")));
        fs::write(
            store.file(root),
            serde_json::to_vec(&serde_json::json!({
                "root":root, "watch_expressions":legacy,
            }))
            .unwrap(),
        )
        .unwrap();
        let s = store.load(root).unwrap();
        let first = &s.watch_expressions;
        assert_eq!(first.len(), MAX_WATCHES);
        assert_eq!(
            first[..4]
                .iter()
                .map(|w| w.name.as_str())
                .collect::<Vec<_>>(),
            ["x", "x", "a\n + b", "v0"]
        );
        assert_ne!(first[0].id, first[1].id);
        assert_eq!(first.last().unwrap().name, "v124");
        store.save(&s).unwrap();
        let raw: Session = serde_json::from_slice(&fs::read(store.file(root)).unwrap()).unwrap();
        assert_eq!(&raw.watch_expressions, first);
        let old: Session = serde_json::from_str("{}").unwrap();
        assert!(old.watch_expressions.is_empty());
        assert!(
            !serde_json::to_string(&old)
                .unwrap()
                .contains("watch_expressions")
        );
    }

    #[test]
    fn escaped_watches_never_make_the_workspace_unreadable() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().to_owned());
        let mut s = Session {
            root: dir.path().into(),
            ..Default::default()
        };
        s.watch_expressions = (0..MAX_WATCHES)
            .map(|i| WatchEntry::new(format!("v{i}{}x", "\u{1}".repeat(WATCH_BYTES - 5))))
            .collect();
        store.save(&s).unwrap();
        let loaded = store.load(dir.path()).unwrap();
        assert!(
            !loaded.watch_expressions.is_empty() && loaded.watch_expressions.len() < MAX_WATCHES
        );
        assert_eq!(
            loaded.watch_expressions,
            s.watch_expressions[..loaded.watch_expressions.len()]
        );
    }

    #[test]
    fn git_messages_keep_latest_99_and_a_draft_on_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = Store::at(root.to_owned());
        let first = root.join("a");
        let second = root.join("b");
        let mut history: Vec<_> = (0..104).map(|i| format!("m{i}")).collect();
        history.extend(["x\0y".into(), "界".repeat(1366), "z".repeat(4097)]);
        let state = Session {
            root: root.to_owned(),
            git_messages: Some(BTreeMap::from([
                (first.clone(), history),
                (second.clone(), vec!["kept".into(), "draft\n🦀".into()]),
                (PathBuf::from("relative"), vec!["invalid".into()]),
                (root.join("../outside"), vec!["invalid".into()]),
            ])),
            ..Default::default()
        };
        let file = store.file(root);
        fs::write(&file, serde_json::to_vec(&state).unwrap()).unwrap();
        let cleaned = store.load(root).unwrap().git_messages.unwrap();
        assert_eq!(cleaned.len(), 2);
        assert_eq!(cleaned[&first].len(), 100);
        assert_eq!(cleaned[&first][0], "m5");
        assert_eq!(cleaned[&first][98], "m103");
        assert_eq!(cleaned[&first][99], "");
        assert_eq!(cleaned[&second], ["kept", "draft\n🦀"]);
        store.save(&state).unwrap();
        let raw: Session = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        assert_eq!(raw.git_messages, Some(cleaned));
    }

    #[test]
    fn git_messages_reserve_drafts_before_escaped_history() {
        let dir = tempfile::tempdir().unwrap();
        let messages = (0..66)
            .map(|i| {
                (
                    dir.path().join(format!("repo-{i:02}")),
                    vec!["\u{1}".repeat(4096), "draft".into()],
                )
            })
            .collect();
        let cleaned = bounded_messages(&messages, MESSAGE_BYTES);
        assert_eq!(cleaned.len(), 64);
        assert!(serde_json::to_vec(&cleaned).unwrap().len() <= MESSAGE_BYTES);
        assert!(cleaned.values().all(|v| v.last().unwrap() == "draft"));
        assert!(cleaned.values().any(|v| v.len() == 1));
    }

    #[test]
    fn git_messages_fit_in_remaining_session_space() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = Store::at(root.to_owned());
        let repo = root.join("repo");
        let mut state = Session {
            root: root.to_owned(),
            history_refs: Some(vec![String::new()]),
            git_messages: Some(BTreeMap::from([(repo.clone(), vec!["draft".into()])])),
            ..Default::default()
        };
        let remaining = SESSION_BYTES as usize - serde_json::to_vec(&state).unwrap().len();
        state.history_refs.as_mut().unwrap()[0] = "x".repeat(remaining);
        state
            .git_messages
            .as_mut()
            .unwrap()
            .get_mut(&repo)
            .unwrap()
            .insert(0, "older".into());
        store.save(&state).unwrap();
        let loaded = store.load(root).unwrap();
        assert_eq!(loaded.history_refs, state.history_refs);
        assert_eq!(loaded.git_messages.unwrap()[&repo], ["draft"]);
        assert_eq!(fs::metadata(store.file(root)).unwrap().len(), SESSION_BYTES);
    }

    #[test]
    fn legacy_history_pages_automatically_and_manual_mode_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = Store::at(root.to_owned());
        let legacy = serde_json::json!({"root": root, "git_hidden_directions": [true, false]});
        fs::write(store.file(root), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let mut state = store.load(root).unwrap();
        assert!(!state.git_manual_history);
        for manual in [true, false] {
            state.git_manual_history = manual;
            store.save(&state).unwrap();
            let loaded = store.load(root).unwrap();
            assert_eq!(loaded.git_manual_history, manual);
            assert_eq!(loaded.git_hidden_directions, [true, false]);
        }
    }

    #[test]
    fn invalid_and_duplicate_function_breakpoints_are_ignored_on_restore() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::at(dir.path().join("sessions"));
        let mut session = Session {
            root: dir.path().to_owned(),
            ..Default::default()
        };
        for (name, hit) in [
            ("foo", "2"),
            ("foo", "1"),
            ("bar", "0"),
            ("bad\nname", ""),
            ("", ""),
        ] {
            session.function_breakpoints.push(FunctionBreakpoint {
                name: name.to_owned(),
                hit_condition: hit.to_owned(),
                enabled: false,
                ..Default::default()
            });
        }
        store.save(&session).unwrap();
        let loaded = store.load(dir.path()).unwrap();
        assert_eq!(
            loaded.function_breakpoints,
            session.function_breakpoints[..1]
        );
        let old: Session = serde_json::from_str("{}").unwrap();
        assert!(old.function_breakpoints.is_empty());
    }

    #[test]
    fn refactor_grouping_is_profile_local_and_never_a_recent_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let profile = Store::at(dir.path().to_owned());
        assert!(!profile.refactor_by_type());
        profile.save_refactor_grouping(true).unwrap();
        assert!(Store::at(dir.path().to_owned()).refactor_by_type());
        assert!(!Store::at(dir.path().join("other")).refactor_by_type());
        assert!(profile.recent().is_empty());
        profile.save_refactor_grouping(false).unwrap();
        assert!(!profile.refactor_by_type());
        fs::write(dir.path().join("refactor-preview.group"), "unknown").unwrap();
        assert!(!profile.refactor_by_type());
    }

    #[test]
    fn per_folder_state_is_atomic_bounded_and_rejects_escape_paths() {
        let old: Breakpoint = serde_json::from_str(r#"{"path":"main.rs","line":7}"#).unwrap();
        assert!(!old.disabled);
        let root = tempfile::tempdir().unwrap();
        let store = Store::at(root.path().join("state"));
        let mut state = Session {
            root: root.path().to_owned(),
            ..Default::default()
        };
        state.tabs.push(View {
            path: "文件.rs".into(),
            line: 12,
            ..Default::default()
        });
        state.active = Some("../outside".into());
        state.breakpoints.insert("文件.rs".into(), vec![4, 1, 4, 0]);
        for (path, line) in [("文件.rs", 4), ("../bad", 1), ("文件.rs", 2)] {
            state.breakpoint_settings.push(Breakpoint {
                path: path.into(),
                line,
                disabled: true,
                condition: "x > 5".into(),
                ..Default::default()
            });
        }
        store.save(&state).unwrap();
        let loaded = store.load(root.path()).unwrap();
        assert_eq!(loaded.active, None);
        assert_eq!(loaded.breakpoints[Path::new("文件.rs")], [1, 4]);
        assert_eq!(loaded.breakpoint_settings, state.breakpoint_settings[..1]);
        assert_eq!(loaded.tabs[0].line, 12);
        store.save(&loaded).unwrap();
        assert_eq!(store.recent(), [root.path()]);
        assert!(store.load(&root.path().join("other")).is_none());
        fs::write(store.file(root.path()), "{").unwrap();
        assert!(store.load(root.path()).is_none());
    }
}
