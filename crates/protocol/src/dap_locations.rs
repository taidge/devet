//! Bounded, replaceable queries for executable columns. These requests never
//! block configuration or source verification.
use super::*;
use std::collections::{HashSet, VecDeque};

const WINDOW: usize = 8;
const MAX_LINES: usize = 2048;
const MAX_CANDIDATES: usize = 16_384;
const PER_LINE: usize = 64;

#[derive(Default)]
pub(super) struct Queue {
    lines: VecDeque<(PathBuf, usize)>,
    count: usize,
}

impl Session {
    pub(super) fn location_capabilities(&mut self, caps: &Value) {
        if let Some(enabled) = caps["supportsBreakpointLocationsRequest"].as_bool() {
            self.state.supports_breakpoint_locations = enabled;
            if !enabled {
                self.clear_locations();
            }
        }
    }

    pub(super) fn clear_locations(&mut self) {
        self.locations = Queue::default();
        self.state.breakpoint_locations.clear();
        self.pending
            .retain(|_, p| !matches!(p, Pending::Locations(..)));
        self.outbox
            .retain(|m| m["command"] != "breakpointLocations" || m["type"] != "request");
    }

    pub(super) fn request_locations(&mut self, points: Points) {
        // A same-line edit may change executable columns. Supersede even
        // an identical request rather than comparing line numbers.
        self.clear_locations();
        if !self.state.supports_breakpoint_locations
            || self.ended
            || !matches!(self.state.phase, Phase::Running | Phase::Paused)
        {
            return;
        }
        'paths: for (path, lines) in points {
            if path.as_os_str().is_empty() {
                continue;
            }
            let mut seen = HashSet::new();
            for line in lines {
                if line == 0 || line > i32::MAX as usize || !seen.insert(line) {
                    continue;
                }
                self.locations.lines.push_back((path.clone(), line));
                if self.locations.lines.len() == MAX_LINES {
                    break 'paths;
                }
            }
        }
        self.pump_locations();
    }

    pub(super) fn pump_locations(&mut self) {
        if self.locations.count >= MAX_CANDIDATES {
            return;
        }
        let in_flight = self
            .pending
            .values()
            .filter(|p| matches!(p, Pending::Locations(..)))
            .count();
        for _ in in_flight..WINDOW {
            let Some((path, line)) = self.locations.lines.pop_front() else {
                break;
            };
            self.request("breakpointLocations",
                json!({"source":{"path":path.to_string_lossy(),"name":path.file_name().unwrap_or_default().to_string_lossy()},"line":line}),
                Pending::Locations(path,line));
        }
    }

    pub(super) fn location_reply(&mut self, path: PathBuf, line: usize, body: &Value) {
        let limit = PER_LINE.min(MAX_CANDIDATES - self.locations.count);
        let mut columns: Vec<_> = items(body, "breakpoints")
            .iter()
            .take(4096)
            .filter(|bp| bp["line"].as_u64() == Some(line as u64))
            .filter_map(|bp| match bp.get("column") {
                None => Some(1),
                Some(c) => c.as_u64().filter(|col| (1..=i32::MAX as u64).contains(col)),
            })
            .map(|c| (line, c as usize))
            .collect();
        columns.sort_unstable();
        columns.dedup();
        columns.truncate(limit);
        if !columns.is_empty() {
            self.locations.count += columns.len();
            let positions = self.state.breakpoint_locations.entry(path).or_default();
            let i = positions.partition_point(|&(n, _)| n < line);
            positions.splice(i..i, columns);
        }
        self.pump_locations();
    }
}
