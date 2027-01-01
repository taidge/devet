//! Decorations use one-based source lines and stable run/case references.
use super::{Case, Outcome, State, continuous, results::History};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Subject {
    pub run: u64,
    pub case: usize,
}
#[derive(Clone, Debug, Eq, PartialEq, Default)]
pub struct File {
    pub lines: BTreeMap<usize, Mark>,
}
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Mark {
    pub ids: Vec<usize>, // discovery indices for tests declared here
    pub label: String,
    pub state: Option<State>,
    pub failures: Vec<Subject>, // latest failures of tests declared here
    pub messages: Vec<Subject>, // failure at this line or declaration fallback
    pub message: String,        // one-line summary for first message
}
#[derive(Default)]
pub struct Index {
    // Discovery index -> exact retained run and case, independent of gutter
    // visibility, shared declaration lines and the current expansion state.
    by_case: HashMap<usize, Subject>,
    files: BTreeMap<PathBuf, (u64, Arc<File>)>,
}

// Decode exactly the same source for line numbers and fingerprints. The common
// editor path already has LF endings and never needs a second string.
pub(super) fn normalized(text: &str) -> Cow<'_, str> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Some((start, rest)) = text.split_once('\r') else {
        return Cow::Borrowed(text);
    };
    let mut result = String::with_capacity(text.len());
    result.push_str(start);
    for part in rest.split('\r') {
        result.push('\n');
        result.push_str(part.strip_prefix('\n').unwrap_or(part));
    }
    Cow::Owned(result)
}

pub(super) fn fingerprint(normalized: &str) -> u64 {
    let mut hash = DefaultHasher::new();
    normalized.hash(&mut hash);
    hash.finish()
}

pub fn source_key(text: &str) -> u64 {
    fingerprint(&normalized(text))
}

// The same source can be parsed through several targets. Conflicting versions
// in one discovery indicate an edit during that scan. Suppress that file.
fn versions(cases: &[Case]) -> HashMap<&Path, Option<u64>> {
    let mut map = HashMap::new();
    for case in cases {
        let key = map
            .entry(case.path.as_path())
            .or_insert(Some(case.source_key));
        if *key != Some(case.source_key) {
            *key = None;
        }
    }
    map
}

struct Latest<'a> {
    subject: Subject,
    outcome: &'a Outcome,
    location: Option<(&'a Path, usize)>,
    error: Option<&'a str>,
}

fn latest<'a>(
    cases: &[Case],
    current: &HashMap<&Path, Option<u64>>,
    history: &'a History,
) -> Vec<Option<Latest<'a>>> {
    let identities = continuous::unique(cases);
    let mut remaining = identities.values().filter(|id| id.is_some()).count();
    let mut resolved = vec![false; cases.len()];
    let mut results: Vec<_> = (0..cases.len()).map(|_| None).collect();
    for run in history
        .runs()
        .iter()
        .filter(|r| &r.profile == history.profile())
    {
        if remaining == 0 {
            break;
        }
        let outcomes = history.outcomes(run.id);
        let sources = versions(&run.cases);
        for (identity, old) in continuous::unique(&run.cases) {
            let Some(&Some(index)) = identities.get(&identity) else {
                continue;
            };
            if resolved[index] {
                continue;
            }
            // A more recent ambiguous run, edited declaration or pending result
            // must not expose an older failure, even after a subsequent undo.
            resolved[index] = true;
            remaining -= 1;
            let Some(old) = old else { continue };
            let case = &cases[index];
            if sources.get(case.path.as_path()) != Some(&Some(case.source_key)) {
                continue;
            }
            let Some(outcome) = outcomes.get(old) else {
                continue;
            };
            let location = outcome.location.as_ref().and_then(|(path, line, _)| {
                let path = path.as_path();
                let version = current.get(path).copied().flatten()?;
                (*line != 0 && sources.get(path) == Some(&Some(version))).then_some((path, *line))
            });
            results[index] = Some(Latest {
                subject: Subject {
                    run: run.id,
                    case: old,
                },
                outcome,
                location,
                error: run.error.as_deref(),
            });
        }
    }
    results
}

fn priority(state: State) -> u8 {
    match state {
        State::Running => 7,
        State::Errored => 6,
        State::Failed => 5,
        State::Queued => 4,
        State::Passed => 3,
        State::Cancelled => 2,
        State::Skipped => 1,
    }
}

const LABEL: usize = 160;
const MESSAGE: usize = 240;

fn summary(raw: &str, max: usize) -> String {
    let mut out = String::new();
    let mut space = false;
    let mut len = 0;
    for ch in raw.chars() {
        if ch.is_whitespace()
            || ch.is_control()
            || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        {
            space = !out.is_empty();
            continue;
        }
        if len + usize::from(space) >= max {
            if len == max {
                out.pop();
            }
            out.push('…');
            break;
        }
        if space {
            out.push(' ');
            len += 1;
            space = false;
        }
        out.push(ch);
        len += 1;
    }
    out
}

fn label(cases: &[Case], ids: &[usize]) -> String {
    match ids {
        [] => String::new(),
        [id] => summary(&cases[*id].name, LABEL),
        _ => {
            let mut label = format!("{} tests: ", ids.len());
            for (i, &id) in ids.iter().take(3).enumerate() {
                if i > 0 {
                    label.push_str(", ");
                }
                let case = &cases[id];
                label.push_str(&summary(&case.name, LABEL));
                if ids
                    .iter()
                    .any(|&other| id != other && case.name == cases[other].name)
                {
                    label.push_str(&format!(" [{}]", summary(&case.target, LABEL)));
                }
            }
            if ids.len() > 3 {
                label.push_str(", …");
            }
            summary(&label, LABEL)
        }
    }
}

impl Index {
    pub fn build(cases: &[Case], history: &History) -> Self {
        let current = versions(cases);
        let latest = latest(cases, &current, history);
        let mut index = Self::default();
        let mut files = HashMap::<&Path, File>::new();
        for (id, case) in cases.iter().enumerate() {
            if current.get(case.path.as_path()) != Some(&Some(case.source_key)) {
                continue;
            }
            let result = latest[id].as_ref();
            if case.has_source() {
                let declaration = files
                    .entry(&case.path)
                    .or_default()
                    .lines
                    .entry(case.line)
                    .or_default();
                declaration.ids.push(id);
                let Some(result) = result else { continue };
                let state = result.outcome.state;
                if declaration
                    .state
                    .is_none_or(|old| priority(state) > priority(old))
                {
                    declaration.state = Some(state);
                }
                if !matches!(state, State::Failed | State::Errored) {
                    continue;
                }
                declaration.failures.push(result.subject);
            }
            let Some(result) =
                result.filter(|r| matches!(r.outcome.state, State::Failed | State::Errored))
            else {
                continue;
            };
            let Some((path, line)) = result.location.or_else(|| {
                case.has_source()
                    .then_some((case.path.as_path(), case.line))
            }) else {
                continue;
            };
            index.by_case.insert(id, result.subject);
            let message = files
                .entry(path)
                .or_default()
                .lines
                .entry(line)
                .or_default();
            if message.messages.is_empty() {
                let detail = if result.outcome.state == State::Errored {
                    result.error.unwrap_or(&result.outcome.message)
                } else {
                    &result.outcome.message
                };
                message.message = summary(detail, MESSAGE);
                if message.message.is_empty() {
                    message.message = "Test failed".into();
                }
            }
            message.messages.push(result.subject);
        }
        for (path, mut file) in files {
            let Some(&Some(key)) = current.get(path) else {
                continue;
            };
            for mark in file.lines.values_mut() {
                mark.label = label(cases, &mark.ids);
                if mark.messages.len() > 1 {
                    let more = format!(" (+{})", mark.messages.len() - 1);
                    mark.message = summary(&mark.message, MESSAGE - more.len());
                    mark.message.push_str(&more);
                }
            }
            index.files.insert(path.to_owned(), (key, Arc::new(file)));
        }
        index
    }

    /// Only current failures with a source anchor can be opened inline.
    pub fn failure(&self, case: usize) -> Option<Subject> {
        self.by_case.get(&case).copied()
    }

    pub fn file(&self, path: &Path, source_key: u64) -> Option<Arc<File>> {
        let (key, file) = self.files.get(path)?;
        (*key == source_key).then(|| Arc::clone(file))
    }

    /// Navigation follows the displayed message, which may be in a different
    /// file from the test declaration. Ties on the same line use discovery order.
    pub fn failures(&self) -> Vec<(Subject, PathBuf, usize, u64)> {
        let mut failures = Vec::new();
        for (path, (key, file)) in &self.files {
            for (&line, mark) in &file.lines {
                for &subject in &mark.messages {
                    failures.push((subject, path.clone(), line, *key));
                }
            }
        }
        failures
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Projection {
    pub doc: u64,
    pub revision: u64,
    pub generation: u64,
    pub file: Arc<File>,
    pub gutter: bool,
    pub inline: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn case(target: &str, name: &str) -> Case {
        Case {
            root: "workspace".into(),
            path: "workspace/src/lib.rs".into(),
            manifest: "workspace/Cargo.toml".into(),
            package: "demo".into(),
            target: target.into(),
            name: name.into(),
            line: 3,
            source_key: source_key("source"),
            ignored: false,
        }
    }

    fn projected(cases: &[Case], history: &History) -> Arc<File> {
        Index::build(cases, history)
            .file(&cases[0].path, cases[0].source_key)
            .unwrap()
    }

    #[test]
    fn discovery_fingerprints_the_parsed_buffer_including_nested_tests() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='demo'\nversion='1.0.0'\n",
        )
        .unwrap();
        let text = "\u{feff}// 多字节\r\n#[test] fn a() {}\rmod inner {\r\n#[test] fn 二() {}\n}\r";
        let lf = "// 多字节\n#[test] fn a() {}\nmod inner {\n#[test] fn 二() {}\n}\n";
        let path = root.join("src/lib.rs");
        std::fs::write(&path, text).unwrap();
        let cases = crate::discover(root).unwrap();
        assert_eq!(cases.len(), 2);
        assert_eq!(cases[0].line, 2);
        assert_eq!(cases[1].line, 4);
        assert_eq!(cases[1].name, "inner::二");
        let key = source_key(lf);
        assert_eq!(source_key(text), key);
        assert!(cases.iter().all(|c| c.source_key == key));
        let index = Index::build(&cases, &History::default());
        let file = index.file(&path, key).unwrap();
        assert!(Arc::ptr_eq(&file, &index.file(&path, key).unwrap()));
        assert_eq!(file.lines[&4].ids, [1]);
        assert_eq!(file.lines[&4].label, "inner::二");
        assert_eq!(file.lines[&4].state, None);
        assert!(index.file(&path, source_key(lf.trim_end())).is_none());
        assert!(index.file(&root.join("another.rs"), key).is_none());
        assert_eq!(source_key("a\r\r\nb\n"), source_key("a\n\nb\n"));
    }

    #[test]
    fn newer_runs_replace_only_their_own_identity_and_keep_original_subjects() {
        let a = case("lib", "same");
        let b = case("bin:demo", "same");
        let cases = [a.clone(), b.clone()];
        let mut history = History::default();
        history.begin(99, vec![b.clone(), a.clone()], false);
        history.line(0, false, "test same ... FAILED");
        history.line(1, false, "test same ... FAILED");
        history.finish(false, false, None);
        let file = projected(&cases, &history);
        let line = &file.lines[&3];
        assert_eq!(line.ids, [0, 1]);
        assert!(line.label.contains("lib") && line.label.contains("bin:demo"));
        assert_eq!(line.state, Some(State::Failed));
        assert_eq!(
            line.failures,
            [Subject { run: 99, case: 1 }, Subject { run: 99, case: 0 }]
        );
        assert_eq!(line.messages, line.failures);
        assert!(line.message.ends_with("(+1)"));

        history.begin(1, vec![a.clone()], true);
        assert_eq!(
            projected(&cases, &history).lines[&3].state,
            Some(State::Failed)
        );
        history.line(0, false, "running 1 test");
        let active = projected(&cases, &history);
        assert_eq!(active.lines[&3].state, Some(State::Running));
        assert_eq!(active.lines[&3].failures, [Subject { run: 99, case: 0 }]);
        history.finish(false, true, None);
        assert_eq!(
            projected(&[a], &history).lines[&3].state,
            Some(State::Cancelled)
        );
        history.begin(2, vec![b], false);
        history.line(0, false, "test same ... ok");
        history.finish(true, false, None);
        let fresh = projected(&cases, &history);
        assert_eq!(fresh.lines[&3].state, Some(State::Passed));
        assert!(fresh.lines[&3].messages.is_empty());
        assert!(fresh.lines[&3].failures.is_empty());
    }

    #[test]
    fn panic_location_requires_both_source_versions_or_falls_back_to_declaration() {
        let temp = tempfile::tempdir().unwrap();
        let mut a = case("lib", "fails");
        a.root = temp.path().to_owned();
        a.path = a.root.join("src/lib.rs");
        a.manifest = a.root.join("Cargo.toml");
        let mut b = a.clone();
        b.path = a.root.join("src/shared.rs");
        b.name = "helper_test".into();
        b.source_key = source_key("helper");
        let mut history = History::default();
        let panic = format!(
            "thread 'fails' panicked at {}:20:7: sample",
            b.path.display()
        );
        history.begin(1, vec![a.clone(), b.clone()], false);
        history.line(0, false, "test fails ... FAILED");
        history.line(0, false, &panic);
        history.finish(false, false, None);
        let id = Subject { run: 1, case: 0 };
        let index = Index::build(&[a.clone(), b.clone()], &history);
        let decl = index.file(&a.path, a.source_key).unwrap();
        assert_eq!(decl.lines[&3].failures, [id]);
        assert!(decl.lines[&3].messages.is_empty());
        let helper = index.file(&b.path, b.source_key).unwrap();
        assert_eq!(helper.lines[&20].messages, [id]);
        assert!(helper.lines[&20].ids.is_empty());
        assert_eq!(helper.lines[&20].message, "sample");
        assert_eq!(helper.lines[&20].state, None);
        assert_eq!(
            index.failures(),
            [
                (
                    Subject { run: 1, case: 1 },
                    b.path.clone(),
                    b.line,
                    b.source_key
                ),
                (id, b.path.clone(), 20, b.source_key),
            ]
        );
        let mut changed = b.clone();
        changed.source_key = source_key("modified helper");
        let fallback = projected(&[a.clone(), changed], &history);
        assert_eq!(fallback.lines[&3].messages, [id]);
        history.begin(2, vec![a.clone()], false);
        history.line(0, false, "test fails ... FAILED");
        history.line(0, false, &panic);
        history.finish(false, false, None);
        let fallback = projected(&[a, b], &history);
        assert_eq!(fallback.lines[&3].messages, [Subject { run: 2, case: 0 }]);
    }

    #[test]
    fn navigation_orders_by_destination_path_line_and_discovery_order() {
        let mut a = case("lib", "last");
        a.path = "workspace/src/z.rs".into();
        let mut b = case("lib", "first");
        b.line = 10;
        let c = case("lib", "second");
        let d = case("bin:demo", "second");
        let cases = vec![a, b, c, d];
        let mut history = History::default();
        history.begin(7, cases.clone(), false);
        history.finish(false, false, None);
        let index = Index::build(&cases, &history);
        for case in 0..cases.len() {
            assert_eq!(index.failure(case), Some(Subject { run: 7, case }));
        }
        assert_eq!(index.failure(cases.len()), None);
        let destinations = index.failures();
        assert_eq!(
            destinations
                .iter()
                .map(|entry| entry.0.case)
                .collect::<Vec<_>>(),
            [2, 3, 1, 0]
        );
        assert_eq!(destinations, index.failures());
        history.clear();
        assert!(Index::build(&cases, &history).failures().is_empty());
    }

    #[test]
    fn edited_or_ambiguous_newer_results_do_not_resurrect_an_older_failure() {
        let original = case("lib", "demo");
        let mut changed = original.clone();
        changed.source_key = source_key("modified");
        changed.line = 7;
        let mut history = History::default();
        history.begin(1, vec![original.clone()], false);
        history.line(0, false, "test demo ... FAILED");
        history.finish(false, false, None);
        let updated = projected(&[changed.clone()], &history);
        assert_eq!(updated.lines[&7].state, None);
        assert!(updated.lines[&7].messages.is_empty());
        let mixed = Index::build(&[original.clone(), changed.clone()], &history);
        assert!(mixed.file(&original.path, original.source_key).is_none());
        assert!(mixed.file(&original.path, changed.source_key).is_none());

        history.begin(2, vec![changed], false);
        history.line(0, false, "test demo ... ok");
        history.finish(true, false, None);
        assert_eq!(
            projected(&[original.clone()], &history).lines[&3].state,
            None
        );
        history.begin(3, vec![original.clone(), original.clone()], false);
        history.line(0, false, "test demo ... FAILED");
        history.finish(false, false, None);
        assert_eq!(projected(&[original], &history).lines[&3].state, None);
    }

    #[test]
    fn local_panic_and_process_error_summaries_are_bounded_unicode_lines() {
        let a = case("lib", "例子");
        let mut history = History::default();
        history.begin(4, vec![a.clone()], false);
        history.line(0, false, "test 例子 ... FAILED");
        history.line(0, false, "thread '例子' panicked at src/lib.rs:9:7:");
        history.line(
            0,
            false,
            &format!("broken\t\u{202e} \0 {}", "🦀".repeat(400)),
        );
        history.finish(false, false, None);
        let file = projected(&[a.clone()], &history);
        assert_eq!(file.lines[&3].failures.len(), 1);
        assert!(file.lines[&3].messages.is_empty());
        let msg = &file.lines[&9].message;
        assert!(msg.starts_with("broken 🦀") && msg.ends_with('…'));
        assert_eq!(msg.chars().count(), MESSAGE);
        history.begin(5, vec![a.clone()], false);
        history.finish(
            false,
            false,
            Some("Compiler stopped\r\n  reason\u{2028}here"),
        );
        let file = projected(&[a], &history);
        assert_eq!(file.lines[&3].state, Some(State::Errored));
        assert_eq!(file.lines[&3].message, "Compiler stopped reason here");
        assert!(!file.lines.contains_key(&9));
    }
}
