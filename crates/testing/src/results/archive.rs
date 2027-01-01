//! Keep coverage attached to the exact run, including its original step and
//! case indices. The report budget is independent of the console log budget.
use super::{CoverageKey, CoverageScope, History, Record, State, Status};
use crate::{
    coverage::{File, Function, Line, Report},
    coverage_run::Reports,
};
use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::Arc,
};

const MAX_ARCHIVES: usize = 16;
const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;

#[cfg(test)]
mod tests;

impl std::fmt::Display for CoverageKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.scope {
            CoverageScope::All => write!(f, "{}:all", self.run),
            CoverageScope::Step(index) => write!(f, "{}:step:{index}", self.run),
            CoverageScope::Case(index) => write!(f, "{}:case:{index}", self.run),
        }
    }
}

impl Record {
    pub fn reports(&self) -> Option<&Reports> {
        self.reports.as_ref()
    }

    pub fn report(&self, scope: CoverageScope) -> Option<&Report> {
        let reports = self.reports()?;
        let (items, index) = match scope {
            CoverageScope::All => return Some(reports.all.as_ref()),
            CoverageScope::Step(i) => (&reports.targets, i),
            CoverageScope::Case(i) => (&reports.individual, i),
        };
        items
            .iter()
            .find(|(i, _)| *i == index)
            .map(|(_, report)| report.as_ref())
    }
}

impl History {
    pub fn attach_coverage(&mut self, id: u64, reports: Reports) -> Result<(), String> {
        let record = self
            .runs
            .front_mut()
            .filter(|r| r.id == id)
            .ok_or("Coverage results belong to an outdated test run")?;
        if !record.coverage || record.cases.is_empty() || record.coverage_received {
            return Err("This run is not awaiting a coverage report".into());
        }
        let completed = match record.status {
            Status::Passed => true,
            Status::Failed => record.outcomes.iter().any(|o| o.state == State::Failed),
            Status::Running | Status::Cancelled => false,
        };
        if !completed
            || record.error.is_some()
            || record.outcomes.iter().any(|o| o.state == State::Errored)
        {
            return Err("Coverage requires a completed test run without process errors".into());
        }

        // Indices can be sparse. Neither the order nor the length of either
        // vector identifies the original target / case of an export.
        let mut steps: HashSet<_> = record.steps.iter().copied().collect();
        if reports
            .targets
            .iter()
            .any(|(index, _)| !steps.remove(index))
        {
            return Err("Unknown or duplicate coverage target".into());
        }
        let mut cases = HashSet::new();
        if reports
            .individual
            .iter()
            .any(|&(index, _)| index >= record.cases.len() || !cases.insert(index))
        {
            return Err("Unknown or duplicate coverage test".into());
        }

        record.reports = Some(reports);
        record.coverage_received = true;
        self.selected_coverage = Some(CoverageKey {
            run: id,
            scope: CoverageScope::All,
        });
        self.trim_archives(MAX_ARCHIVE_BYTES);
        Ok(())
    }

    pub fn selected_coverage(&self) -> Option<CoverageKey> {
        self.selected_coverage
    }

    pub fn report(&self, key: CoverageKey) -> Option<&Report> {
        self.get(key.run)?.report(key.scope)
    }

    pub fn select_coverage(&mut self, key: Option<CoverageKey>) -> Result<(), String> {
        if key.is_some_and(|key| self.report(key).is_none()) {
            return Err("This coverage report is no longer available".into());
        }
        self.selected_coverage = key;
        Ok(())
    }

    pub fn clear_coverage(&mut self) {
        self.selected_coverage = None;
        for record in &mut self.runs {
            record.reports = None;
        }
    }

    fn trim_archives(&mut self, limit: usize) {
        // Recount only on successful attachment. The newest archive stays
        // complete even when it alone exceeds the entire budget.
        let mut usage = Footprint::default();
        let mut count = 0;
        for record in &mut self.runs {
            let Some(reports) = &record.reports else {
                continue;
            };
            count += 1;
            if count <= MAX_ARCHIVES && usage.bytes <= limit {
                usage.add(reports);
            }
            if count > 1 && (count > MAX_ARCHIVES || usage.bytes > limit) {
                record.reports = None;
                if self
                    .selected_coverage
                    .is_some_and(|key| key.run == record.id)
                {
                    self.selected_coverage = None;
                }
            }
        }
    }
}

// A single-target run can reuse a report for the aggregate, step and case.
// File line maps can also be shared. Keep identities only during accounting,
// never a second set of Arc owners. Estimate B-tree nodes at half occupancy
// so even very dense line coverage requires no per-line walk.
#[derive(Default)]
struct Footprint {
    bytes: usize,
    reports: HashSet<*const Report>,
    lines: HashSet<*const BTreeMap<usize, Line>>,
}

impl Footprint {
    fn add(&mut self, reports: &Reports) {
        self.report(&reports.all);
        for group in [&reports.targets, &reports.individual] {
            self.bytes += group.capacity() * size_of::<(usize, Arc<Report>)>();
            for (_, report) in group {
                self.report(report);
            }
        }
    }

    fn report(&mut self, report: &Arc<Report>) {
        if !self.reports.insert(Arc::as_ptr(report)) {
            return;
        }
        self.bytes += size_of::<Report>() + 2 * size_of::<usize>();
        self.bytes += tree_bytes::<PathBuf, File>(report.files.len());
        for (path, file) in &report.files {
            self.bytes += path.capacity() + file.functions.capacity() * size_of::<Function>();
            for function in &file.functions {
                self.bytes += function.label.capacity();
            }
            if self.lines.insert(Arc::as_ptr(&file.lines)) {
                self.bytes += size_of::<BTreeMap<usize, Line>>() + 2 * size_of::<usize>();
                self.bytes += tree_bytes::<usize, Line>(file.lines.len());
            }
        }
    }
}

fn tree_bytes<K, V>(len: usize) -> usize {
    // Even a one-element map has a whole root node.
    if len == 0 {
        0
    } else {
        (len * 2).max(11) * size_of::<(K, V)>()
    }
}
