//! Exception filter definitions are adapter-specific. Exception details
//! belong to the reporting thread at one stop, not to a stack-frame handle.
use super::*;

pub(super) struct Stop {
    thread: Option<i64>,
    detail: ExceptionDetail,
    requested: bool,
}

fn add_detail(lines: &mut Vec<String>, text: &str) {
    for line in text.lines().take(32usize.saturating_sub(lines.len())) {
        if !line.trim().is_empty() {
            lines.push(line.chars().take(1024).collect());
        }
    }
}

fn details(lines: &mut Vec<String>, info: &Value, depth: usize) {
    if depth >= 6 || lines.len() >= 32 || !info.is_object() {
        return;
    }
    let name = info["fullTypeName"]
        .as_str()
        .or_else(|| info["typeName"].as_str())
        .unwrap_or("");
    let message = label(&info["message"]);
    if depth > 0 {
        add_detail(lines, "Caused by");
    }
    if !name.is_empty() {
        add_detail(lines, name);
    }
    if !message.is_empty() {
        add_detail(lines, &message);
    }
    if let Some(stack) = info["stackTrace"].as_str() {
        add_detail(lines, stack);
    }
    for inner in items(info, "innerException").iter().take(8) {
        if lines.len() >= 32 {
            break;
        }
        details(lines, inner, depth + 1);
    }
}

impl Session {
    pub(super) fn filter_capabilities(&mut self, caps: &Value) {
        if let Some(supported) = caps["supportsExceptionInfoRequest"].as_bool()
            && self.modes.info != supported
        {
            self.modes.info = supported;
            if !supported {
                self.pending
                    .retain(|_, p| !matches!(p, Pending::ExceptionInfo { .. }));
                if let Some(stop) = &mut self.modes.stop {
                    stop.requested = false;
                }
            } else {
                self.select_exception();
            }
        }
        let options = caps["supportsExceptionFilterOptions"]
            .as_bool()
            .unwrap_or(self.modes.options);
        let mut changed = options != self.modes.options;
        self.modes.options = options;
        let previous = !self.state.exception_filters.is_empty();
        if let Some(definitions) = caps["exceptionBreakpointFilters"].as_array() {
            let mut filters = Vec::new();
            let mut ids = HashSet::new();
            self.modes.conditional_filters.clear();
            for definition in definitions.iter().take(MAX_ROWS) {
                let Some(id) = inspect::reference(&definition["filter"])
                    .filter(|s| s.len() <= 256 && !s.chars().any(char::is_control))
                else {
                    continue;
                };
                if !ids.insert(id) {
                    continue;
                }
                let mut row = self
                    .state
                    .exception_filters
                    .iter()
                    .find(|f| f.id == id)
                    .cloned()
                    .unwrap_or_else(|| ExceptionFilter {
                        token: inspect::token(),
                        id: id.to_owned(),
                        enabled: definition["default"] == true,
                        ..Default::default()
                    });
                row.label = label(&definition["label"]);
                if row.label.trim().is_empty() {
                    row.label.clone_from(&row.id);
                }
                row.description = label(&definition["description"]);
                if definition["supportsCondition"] == true {
                    self.modes.conditional_filters.insert(id.to_owned());
                }
                filters.push(row);
            }
            changed |= self.state.exception_filters != filters;
            self.state.exception_filters = filters;
        }
        for filter in &mut self.state.exception_filters {
            let supported = options && self.modes.conditional_filters.contains(&filter.id);
            changed |= filter.supports_condition != supported;
            filter.supports_condition = supported;
        }
        if changed && (previous || !self.state.exception_filters.is_empty()) {
            self.change_group(Group::Exceptions);
        }
    }

    pub(in super::super) fn clear_exception(&mut self) {
        self.pending
            .retain(|_, p| !matches!(p, Pending::ExceptionInfo { .. }));
        self.modes.stop = None;
        self.state.exception = None;
    }

    pub(in super::super) fn exception_stopped(&mut self, body: &Value) {
        self.clear_exception();
        if body["reason"] != "exception" {
            return;
        }
        let mut detail = ExceptionDetail {
            id: "Exception".into(),
            description: label(&body["description"]),
            ..Default::default()
        };
        let text = label(&body["text"]);
        if detail.description.is_empty() {
            detail.description = text;
        } else if text != detail.description {
            add_detail(&mut detail.details, &text);
        }
        self.modes.stop = Some(Stop {
            thread: self.state.thread,
            detail,
            requested: false,
        });
        self.select_exception();
    }

    pub(in super::super) fn select_exception(&mut self) {
        let Some(stop) = &mut self.modes.stop else {
            return;
        };
        // A stopped event can omit threadId. Adopt the first thread that
        // threads() selects, but never ask another thread about this stop.
        if stop.thread.is_none() {
            stop.thread = self.state.thread;
        }
        if stop.thread != self.state.thread {
            self.state.exception = None;
            return;
        }
        self.state.exception = Some(stop.detail.clone());
        if let Some(thread) = stop.thread
            && !stop.requested
            && self.modes.info
            && self.state.phase == Phase::Paused
            && !self.pending.values().any(|p| matches!(p, Pending::Resume))
        {
            stop.requested = true;
            self.request(
                "exceptionInfo",
                json!({"threadId":thread}),
                Pending::ExceptionInfo {
                    stop: self.state.stop_id,
                    thread,
                },
            );
        }
    }

    pub(in super::super) fn exception_reply(
        &mut self,
        id: u64,
        thread: i64,
        result: Result<&Value, &str>,
    ) {
        if self.state.phase != Phase::Paused || self.state.stop_id != id || !self.modes.info {
            return;
        }
        let Some(stop) = self
            .modes
            .stop
            .as_mut()
            .filter(|s| s.thread == Some(thread))
        else {
            return;
        };
        let detail = &mut stop.detail;
        match result {
            Err(message) => add_detail(&mut detail.details, message),
            Ok(body) => {
                let name = label(&body["exceptionId"]);
                if !name.trim().is_empty() {
                    detail.id = name;
                }
                let description = label(&body["description"]);
                if !description.trim().is_empty() {
                    detail.description = description;
                }
                detail.break_mode = label(&body["breakMode"]);
                details(&mut detail.details, &body["details"], 0);
            }
        }
        if self.state.thread == Some(thread) {
            self.state.exception = Some(detail.clone());
        }
    }
}
