//! The harness stream is per target. Names, including diagnostics from a
//! failed test's captured output, must not leak into other binaries.
use super::{Case, groups};
use regex::Regex;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum State {
    Queued,
    Running,
    Passed,
    Failed,
    Skipped,
    Errored,
    Cancelled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Outcome {
    pub state: State,
    pub location: Option<(PathBuf, usize, usize)>,
    pub message: String,
}

impl Outcome {
    fn pending(&self) -> bool {
        matches!(self.state, State::Queued | State::Running)
    }
    fn append(&mut self, text: &str) {
        if text.is_empty() || text.starts_with("note: run with") || self.message.len() >= 1024 {
            return;
        }
        if !self.message.is_empty() {
            self.message.push('\n');
        }
        let take = text.floor_char_boundary(1024 - self.message.len());
        self.message.push_str(&text[..take]);
    }
}

// Only the initiating line owns a panic location. Continuations carry the
// classification even when the heading has fallen out of the log ring.
pub(super) struct Capture {
    pub case: usize,
    pub part: Part,
}

pub(super) enum Part {
    Output,
    Panic(Option<Box<(PathBuf, usize, usize)>>),
    Detail,
}

#[derive(Default)]
struct Section {
    // --show-output starts after all the status rows. Its payload is user
    // text, even when it looks exactly like the harness starting a new test.
    details: bool,
    expected: Option<State>,
    owner: Option<usize>,
    panic: bool,
}

struct Stream {
    indices: BTreeMap<String, Vec<usize>>,
    section: Section,
    done: bool,
}

impl Stream {
    fn complete(&mut self, outcomes: &mut [Outcome]) {
        for &index in self.indices.values().flatten() {
            let outcome = &mut outcomes[index];
            if outcome.pending() {
                outcome.state = State::Skipped;
                outcome.message = "No matching test in the active build configuration".into();
            }
        }
        self.section = Section::default();
        self.done = true;
    }
}

pub struct Tracker {
    cases: Vec<Case>,
    outcomes: Vec<Outcome>,
    streams: Vec<Stream>,
}

impl Tracker {
    pub fn new(cases: &[Case]) -> Self {
        let streams = groups(cases)
            .into_iter()
            .map(|group| Stream {
                indices: group
                    .names
                    .into_iter()
                    .map(|(name, ids)| (name.to_owned(), ids))
                    .collect(),
                section: Section::default(),
                done: false,
            })
            .collect();
        Self {
            cases: cases.to_vec(),
            outcomes: vec![
                Outcome {
                    state: State::Queued,
                    location: None,
                    message: String::new()
                };
                cases.len()
            ],
            streams,
        }
    }

    pub fn results(&self) -> &[Outcome] {
        &self.outcomes
    }

    pub(super) fn into_results(self) -> Vec<Outcome> {
        self.outcomes
    }

    /// Use the harness partition itself, including splits for long argument lists.
    pub(super) fn step_indices(&self) -> (Vec<usize>, usize) {
        let mut steps = vec![0; self.cases.len()];
        for (step, stream) in self.streams.iter().enumerate() {
            for &index in stream.indices.values().flatten() {
                steps[index] = step;
            }
        }
        (steps, self.streams.len())
    }

    pub(super) fn step_succeeded(&mut self, step: usize) {
        if let Some(stream) = self.streams.get_mut(step).filter(|s| !s.done) {
            stream.complete(&mut self.outcomes);
        }
    }

    pub fn line(&mut self, step: usize, line: &str) {
        let _ = self.observe(step, line);
    }

    pub(super) fn next_invocation(&mut self, step: usize) {
        if let Some(stream) = self.streams.get_mut(step).filter(|s| !s.done) {
            stream.section = Section::default();
        }
    }

    pub(super) fn observe(&mut self, step: usize, raw: &str) -> Option<Capture> {
        let stream = self.streams.get_mut(step).filter(|s| !s.done)?;
        let line = raw.trim();
        if line.starts_with("test result: ")
            && (!stream.section.details || stream.section.owner.is_none())
        {
            stream.complete(&mut self.outcomes);
            return None;
        }
        let section = raw.trim_end();
        if matches!(section, "failures:" | "successes:") {
            stream.section = Section {
                details: true,
                expected: Some(if section == "failures:" {
                    State::Failed
                } else {
                    State::Passed
                }),
                ..Section::default()
            };
            return None;
        }
        if let Some(name) = section
            .strip_prefix("---- ")
            .and_then(|s| s.strip_suffix(" stdout ----"))
        {
            let name = name.strip_suffix(" - should panic").unwrap_or(name);
            let expected = stream.section.expected;
            stream.section.details = true;
            stream.section.panic = false;
            stream.section.owner = stream
                .indices
                .get(name)
                .and_then(|ids| ids.first())
                .copied()
                .filter(|&index| {
                    let state = self.outcomes[index].state;
                    matches!(state, State::Passed | State::Failed)
                        && expected.is_none_or(|s| s == state)
                });
            return None;
        }
        if stream.section.details && stream.section.owner.is_none() {
            return None;
        }
        if let Some((thread, panic)) = line
            .strip_prefix("thread ")
            .and_then(|text| text.split_once(" panicked at "))
        {
            let thread = thread
                .strip_prefix('\'')
                .and_then(|s| s.split_once('\''))
                .map(|(n, _)| n);
            let name = stream
                .section
                .owner
                .map(|i| self.cases[i].name.as_str())
                .or(thread)?;
            let indices = stream.indices.get(name)?;
            let case = *indices.first()?;
            // An expected panic is ordinary captured output on a passing test.
            if self.outcomes[case].state == State::Passed {
                return Some(Capture {
                    case,
                    part: Part::Output,
                });
            }
            for &index in indices {
                panic_detail(&mut self.outcomes[index], &self.cases[index], panic);
            }
            // An uncaptured panic can precede the status row (notably
            // should_panic). Don't swallow the subsequent harness status.
            if self.outcomes[case].state == State::Failed {
                stream.section.owner = Some(case);
                stream.section.panic = true;
            }
            let location = self.outcomes[case]
                .location
                .as_ref()
                .filter(|(path, _, _)| path.as_os_str().len() <= 16 * 1024)
                .map(|location| Box::new(location.clone()));
            return Some(Capture {
                case,
                part: Part::Panic(location),
            });
        }
        if let Some(case) = stream.section.owner {
            if self.outcomes[case].state == State::Failed {
                for &index in &stream.indices[&self.cases[case].name] {
                    self.outcomes[index].append(line);
                }
            }
            let part = if stream.section.panic {
                Part::Detail
            } else {
                Part::Output
            };
            return Some(Capture { case, part });
        }
        if line.starts_with("running ") && (line.ends_with(" tests") || line.ends_with(" test")) {
            for &index in stream.indices.values().flatten() {
                if self.outcomes[index].state == State::Queued {
                    self.outcomes[index].state = State::Running;
                }
            }
            return None;
        }
        let row = line.strip_prefix("test ")?;
        let (name, status) = row.split_once(" ...")?;
        let name = name.strip_suffix(" - should panic").unwrap_or(name);
        let indices = stream.indices.get(name)?;
        let status = status.trim();
        let state = match status.split([' ', ',']).next() {
            Some("ok") => State::Passed,
            Some("FAILED") => State::Failed,
            Some("ignored") => State::Skipped,
            Some("") => State::Running,
            _ => return None,
        };
        for &index in indices {
            let outcome = &mut self.outcomes[index];
            outcome.state = state;
            if state == State::Skipped {
                let reason = status.strip_prefix("ignored, ").unwrap_or("Ignored");
                outcome.message = reason[..reason.floor_char_boundary(1024)].to_owned();
            } else if state == State::Passed {
                outcome.message.clear();
                outcome.location = None;
            }
        }
        None
    }

    pub fn finish(&mut self, success: bool, cancelled: bool) {
        for stream in &mut self.streams {
            stream.done = true;
        }
        for outcome in &mut self.outcomes {
            if outcome.pending() {
                let (state, reason) = if cancelled {
                    (State::Cancelled, "Test run cancelled")
                } else if success {
                    (
                        State::Skipped,
                        "No matching test in the active build configuration",
                    )
                } else {
                    (
                        State::Errored,
                        "Test process exited before reporting a result",
                    )
                };
                outcome.state = state;
                if outcome.message.is_empty() {
                    outcome.message = reason.into();
                }
            } else if outcome.state == State::Failed && outcome.message.is_empty() {
                outcome.message = "Test failed".into();
            }
        }
    }
}

// Rust can report paths relative to the package or the workspace manifest.
fn source_path(case: &Case, file: &str) -> Option<PathBuf> {
    let path = Path::new(file);
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    if path.is_absolute() {
        return path.starts_with(&case.root).then(|| path.to_owned());
    }
    if case.path.ends_with(path) {
        return Some(case.path.clone());
    }
    let dir = case.manifest.parent()?;
    dir.ancestors()
        .take_while(|p| p.starts_with(&case.root))
        .map(|base| base.join(path))
        .find(|p| p.is_file() && p.starts_with(&case.root))
}

fn panic_detail(out: &mut Outcome, case: &Case, panic: &str) {
    // The concise outcome and its position must describe the same panic.
    out.location = None;
    out.message.clear();
    static LOCATION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(.+?):([0-9]+):([0-9]+)(?::\s*(.*))?$").unwrap());
    // Older rustc printed the reason on the same line before the source path.
    let location = if let Some((message, location)) = panic.rsplit_once("', ") {
        out.append(message.trim_start_matches('\''));
        location
    } else {
        panic
    };
    if let Some(captures) = LOCATION.captures(location) {
        if let Some(path) = source_path(case, &captures[1])
            && let (Ok(line), Ok(column)) =
                (captures[2].parse::<usize>(), captures[3].parse::<usize>())
            && line > 0
            && column > 0
        {
            out.location = Some((path, line, column));
        }
        if let Some(message) = captures.get(4) {
            out.append(message.as_str());
        }
    } else {
        out.append(location);
    }
}
