//! Test-specific messages from retained libtest output.
use crate::{
    State,
    results::{History, Status},
    tracker::Part,
};
use std::{collections::HashSet, path::PathBuf};

#[cfg(test)]
mod tests;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub text: String,
    pub location: Option<(PathBuf, usize, usize)>,
    pub error: bool,
}

impl History {
    /// Build the picker in one pass over the log and one over the cases.
    /// Duplicate selections within one binary share a single harness filter.
    pub fn message_cases(&self, id: u64) -> Vec<usize> {
        let Some(record) = self
            .get(id)
            .filter(|r| matches!(r.status, Status::Passed | Status::Failed))
        else {
            return Vec::new();
        };
        let captured: HashSet<_> = record
            .lines
            .iter()
            .filter_map(|line| {
                let index = line.capture.as_ref()?.case;
                (!line.text.is_empty()).then(|| (line.step, record.cases[index].name.as_str()))
            })
            .collect();
        self.outcomes(id)
            .iter()
            .enumerate()
            .filter_map(|(i, result)| {
                let available = match result.state {
                    State::Failed | State::Errored => true,
                    State::Passed => {
                        captured.contains(&(record.steps[i], record.cases[i].name.as_str()))
                    }
                    _ => false,
                };
                available.then_some(i)
            })
            .collect()
    }

    /// Messages in capture order. Completed case indices are immutable.
    pub fn messages(&self, run: u64, case: usize) -> Vec<Message> {
        let Some(record) = self
            .get(run)
            .filter(|r| matches!(r.status, Status::Passed | Status::Failed))
        else {
            return Vec::new();
        };
        let Some(outcome) = self.outcomes(run).get(case) else {
            return Vec::new();
        };
        let failed = match outcome.state {
            State::Failed | State::Errored => true,
            State::Passed => false,
            _ => return Vec::new(),
        };

        let mut messages: Vec<Message> = Vec::new();
        for output in &record.lines {
            let Some(tag) = &output.capture else { continue };
            if output.step != record.steps[case]
                || (tag.case != case && record.cases[tag.case].name != record.cases[case].name)
            {
                continue;
            }
            // A thread can panic in a passing test (e.g. #[should_panic]).
            // Its diagnostic remains ordinary stdout and has no error link.
            let error = failed && !matches!(tag.part, Part::Output);
            let heading = error && matches!(tag.part, Part::Panic(_));
            if !heading && let Some(previous) = messages.last_mut().filter(|m| m.error == error) {
                previous.text.push('\n');
                previous.text.push_str(&output.text);
                continue;
            }
            let location = match &tag.part {
                Part::Panic(at) if error => at.as_deref().cloned(),
                _ => None,
            };
            messages.push(Message {
                text: output.text.clone(),
                location,
                error,
            });
        }
        messages.retain_mut(|m| {
            // libtest separates sections with empty lines. Preserve the
            // indentation, spaces and internal blank lines of the output.
            m.text.truncate(m.text.trim_end_matches('\n').len());
            !m.text.is_empty()
        });
        if failed && !messages.iter().any(|m| m.error) {
            if let Some(capture) = messages.last_mut() {
                // Non-panicking failures (Result::Err, missing expected
                // panic, etc.) can report their reason only in stdout.
                capture.error = true;
            } else {
                let reason = record
                    .error
                    .as_deref()
                    .filter(|_| outcome.state == State::Errored)
                    .unwrap_or(&outcome.message);
                messages.push(Message {
                    text: if reason.is_empty() {
                        "Test failed".into()
                    } else {
                        reason.to_owned()
                    },
                    location: outcome.location.clone(),
                    error: true,
                });
            }
        }
        messages
    }
}
