//! Session-local instruction and exception breakpoints. DAP replaces each
//! group atomically, so keep one write in flight per group and coalesce edits.
use super::*;
use std::collections::HashSet;
#[path = "dap_exception.rs"]
mod exception;

const MAX_ROWS: usize = 128;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    Instructions,
    Exceptions,
}

#[derive(Default)]
struct Channel {
    revision: u64,
    ids: HashMap<i64, u64>, // adapter id -> local, never reused, UI token
    acknowledged_empty: bool,
    failed: bool,
}

#[derive(Default)]
pub(super) struct Modes {
    channels: [Channel; 2],
    options: bool,
    conditional_filters: HashSet<String>,
    info: bool,
    stop: Option<exception::Stop>,
    applied_instructions: Vec<InstructionBreakpoint>,
    applied_filters: Vec<ExceptionFilter>,
}

pub(super) struct Batch {
    group: Group,
    revision: u64,
    instructions: Vec<InstructionBreakpoint>,
    filters: Vec<ExceptionFilter>,
}

fn condition(input: &str, supported: bool) -> Result<String, &'static str> {
    let value = input.trim();
    if !value.is_empty() && !supported {
        return Err("Adapter does not support this breakpoint condition");
    }
    if value.chars().count() > 1024 || input.chars().any(char::is_control) {
        return Err("Use a single-line condition of at most 1024 characters");
    }
    Ok(value.to_owned())
}

fn valid_address(value: &str) -> bool {
    if value.is_empty() || value.len() > 128 {
        return false;
    }
    if let Some(hex) = value
        .strip_prefix("0x")
        .or_else(|| value.strip_prefix("0X"))
    {
        !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
    } else {
        value.bytes().all(|b| b.is_ascii_digit())
    }
}

fn usable_instruction(row: &InstructionBreakpoint, support: [bool; 3]) -> bool {
    !row.disabled
        && (row.condition.is_empty() || support[0])
        && (row.hit_condition.is_empty() || support[1])
}

fn usable_filter(row: &ExceptionFilter) -> bool {
    row.enabled && (row.condition.is_empty() || row.supports_condition)
}

fn status(bp: &Value, removed: bool, implicit: bool) -> (bool, String) {
    if removed {
        return (false, "Removed by adapter".into());
    }
    let verified = implicit || bp["verified"] == true;
    let mut message = label(&bp["message"]);
    if !verified && message.is_empty() {
        message = "Unverified".into();
    }
    (verified, message)
}

impl Session {
    pub(super) fn invalidate_mode_bindings(&mut self) {
        // Keep capabilities and user-chosen exception filters. Instruction
        // addresses and acknowledged breakpoint IDs belong to the old image.
        self.clear_exception();
        self.modes.channels = Default::default();
        self.modes.applied_instructions.clear();
        self.modes.applied_filters.clear();
        self.state.instruction_breakpoints.clear();
        for filter in &mut self.state.exception_filters {
            filter.verified = false;
            filter.message.clear();
        }
    }

    pub(super) fn finish_modes(&mut self) {
        self.modes = Modes::default();
        self.state.instruction_breakpoints.clear();
        self.state.exception_filters.clear();
        self.state.exception = None;
        self.state.supports_instructions = false;
        self.state.supports_instruction_conditions = false;
        self.state.supports_instruction_hits = false;
    }

    pub(super) fn mode_capabilities(&mut self, caps: &Value) {
        let old = (
            self.state.supports_instructions,
            self.state.supports_instruction_conditions,
            self.state.supports_instruction_hits,
        );
        for (i, key) in [
            "supportsConditionalBreakpoints",
            "supportsHitConditionalBreakpoints",
            "supportsLogPoints",
        ]
        .iter()
        .enumerate()
        {
            if let Some(v) = caps[*key].as_bool() {
                self.point_support[i] = v;
            }
        }
        let enabled = caps["supportsInstructionBreakpoints"]
            .as_bool()
            .unwrap_or(old.0);
        let new = (
            enabled,
            enabled && self.point_support[0],
            enabled && self.point_support[1],
        );
        if old != new {
            (
                self.state.supports_instructions,
                self.state.supports_instruction_conditions,
                self.state.supports_instruction_hits,
            ) = new;
            if !enabled {
                self.modes.channels[Group::Instructions as usize] = Channel::default();
                self.state.instruction_breakpoints.clear();
                self.modes.applied_instructions.clear();
                self.pending.retain(|_,p| !matches!(p,Pending::SetModes(batch) if batch.group==Group::Instructions));
            }
            self.change_group(Group::Instructions);
        }
        self.filter_capabilities(caps);
    }

    pub(super) fn configure_modes(&mut self) {
        // A fresh initialized event asks for a full configuration, even
        // when the last running process acknowledged an empty group.
        for channel in &mut self.modes.channels {
            channel.acknowledged_empty = false;
        }
        if self.state.supports_instructions {
            self.change_group(Group::Instructions);
        }
        if !self.state.exception_filters.is_empty() {
            self.change_group(Group::Exceptions);
        }
    }

    pub(super) fn mode_policy(&mut self, mute_changed: bool, enable_all: Option<bool>) {
        let mut changed = mute_changed && !self.state.instruction_breakpoints.is_empty();
        if let Some(enabled) = enable_all {
            for row in &mut self.state.instruction_breakpoints {
                changed |= row.disabled == enabled;
                row.disabled = !enabled;
            }
        }
        if changed || self.modes.channels[Group::Instructions as usize].failed {
            self.change_group(Group::Instructions);
        }
        // Catch filters are independent preferences. Muting masks them, but
        // enable/disable-all must never alter the user's choices.
        if (mute_changed && !self.state.exception_filters.is_empty())
            || self.modes.channels[Group::Exceptions as usize].failed
        {
            self.change_group(Group::Exceptions);
        }
    }

    pub(super) fn mode_control(&mut self, control: Control) {
        if self.ended || self.state.phase == Phase::Ended {
            return;
        }
        if let Err(reason) = self.update_mode(control) {
            self.output(reason);
            self.state.info = reason.into();
        }
    }

    fn update_mode(&mut self, control: Control) -> Result<(), &'static str> {
        if let Control::SetException {
            token,
            enabled,
            condition: input,
        } = control
        {
            let filter = self
                .state
                .exception_filters
                .iter_mut()
                .find(|f| f.token == token)
                .ok_or("Exception filter is no longer available")?;
            let edit = condition(&input, filter.supports_condition)?;
            filter.enabled = enabled;
            filter.condition = edit;
            self.change_group(Group::Exceptions);
            return Ok(());
        }
        if !self.state.supports_instructions {
            return Err("Adapter does not support instruction breakpoints");
        }
        let rows = &mut self.state.instruction_breakpoints;
        let stale = "Instruction breakpoint is no longer available";
        match control {
            Control::ToggleInstruction {
                stop_id,
                frame,
                address,
            } => {
                if self.state.phase != Phase::Paused
                    || self.state.stop_id != stop_id
                    || self.state.frame != Some(frame)
                    || self.pending.values().any(|p| matches!(p, Pending::Resume))
                    || !valid_address(&address)
                    || !self.state.disassembly.as_ref().is_some_and(|page| {
                        page.instructions.iter().any(|i| {
                            i.address == address && i.text != "<unavailable>" && !i.text.is_empty()
                        })
                    })
                {
                    return Err("Select an instruction on the current disassembly page");
                }
                if let Some(index) = rows.iter().position(|r| r.address == address) {
                    rows.remove(index);
                } else {
                    if rows.len() >= MAX_ROWS {
                        return Err("Instruction breakpoint limit reached");
                    }
                    rows.push(InstructionBreakpoint {
                        token: inspect::token(),
                        address,
                        ..Default::default()
                    });
                }
            }
            Control::EditInstruction {
                token,
                condition: input,
                hit_condition,
            } => {
                let row = rows.iter_mut().find(|r| r.token == token).ok_or(stale)?;
                let edit = condition(&input, self.state.supports_instruction_conditions)?;
                let hit = condition(&hit_condition, self.state.supports_instruction_hits)?;
                row.condition = edit;
                row.hit_condition = hit;
            }
            Control::RemoveInstruction(token) => {
                let index = rows.iter().position(|r| r.token == token).ok_or(stale)?;
                rows.remove(index);
            }
            Control::ClearInstructions => rows.clear(),
            _ => unreachable!(),
        }
        self.change_group(Group::Instructions);
        Ok(())
    }

    fn change_group(&mut self, group: Group) {
        let channel = &mut self.modes.channels[group as usize];
        channel.revision += 1;
        channel.ids.clear();
        match group {
            Group::Instructions => {
                for row in &mut self.state.instruction_breakpoints {
                    row.verified = false;
                    row.message = if row.disabled {
                        "Disabled".into()
                    } else if self.state.breakpoints_muted {
                        "Muted".into()
                    } else if usable_instruction(row, self.point_support) {
                        "Pending".into()
                    } else {
                        "Condition unsupported".into()
                    };
                }
            }
            Group::Exceptions => {
                for row in &mut self.state.exception_filters {
                    row.verified = false;
                    row.message = if !row.enabled {
                        String::new()
                    } else if self.state.breakpoints_muted {
                        "Muted".into()
                    } else if usable_filter(row) {
                        "Pending".into()
                    } else {
                        "Condition unsupported".into()
                    };
                }
            }
        }
        self.transmit_group(group);
    }

    fn transmit_group(&mut self, group: Group) {
        if !self.configuring
            || self
                .pending
                .values()
                .any(|p| matches!(p,Pending::SetModes(old) if old.group==group))
        {
            return;
        }
        let mut batch = Batch {
            group,
            revision: self.modes.channels[group as usize].revision,
            instructions: vec![],
            filters: vec![],
        };
        let (command, args) = match group {
            Group::Instructions => {
                if !self.state.supports_instructions {
                    return;
                }
                batch.instructions = self
                    .state
                    .instruction_breakpoints
                    .iter()
                    .filter(|r| {
                        !self.state.breakpoints_muted && usable_instruction(r, self.point_support)
                    })
                    .cloned()
                    .collect();
                let list: Vec<_> = batch
                    .instructions
                    .iter()
                    .map(|row| {
                        let mut point = json!({"instructionReference":row.address});
                        if !row.condition.is_empty() {
                            point["condition"] = json!(row.condition);
                        }
                        if !row.hit_condition.is_empty() {
                            point["hitCondition"] = json!(row.hit_condition);
                        }
                        point
                    })
                    .collect();
                ("setInstructionBreakpoints", json!({"breakpoints":list}))
            }
            Group::Exceptions => {
                batch.filters = self
                    .state
                    .exception_filters
                    .iter()
                    .filter(|r| !self.state.breakpoints_muted && usable_filter(r))
                    .cloned()
                    .collect();
                let args = if self.modes.options {
                    let options: Vec<_> = batch
                        .filters
                        .iter()
                        .map(|row| {
                            let mut option = json!({"filterId":row.id});
                            if !row.condition.is_empty() {
                                option["condition"] = json!(row.condition);
                            }
                            option
                        })
                        .collect();
                    json!({"filters":[],"filterOptions":options})
                } else {
                    let filters: Vec<_> = batch.filters.iter().map(|row| &row.id).collect();
                    json!({"filters":filters})
                };
                ("setExceptionBreakpoints", args)
            }
        };
        let channel = &mut self.modes.channels[group as usize];
        if channel.acknowledged_empty && batch.instructions.is_empty() && batch.filters.is_empty() {
            return;
        }
        channel.failed = false;
        channel.acknowledged_empty = false;
        if self.configuration_sent {
            self.state.info = match group {
                Group::Instructions => "Updating instruction breakpoints…",
                Group::Exceptions => "Updating exception filters…",
            }
            .into();
        }
        self.request(command, args, Pending::SetModes(batch));
    }

    pub(super) fn mode_reply(&mut self, batch: Batch, result: Result<&Value, &str>) {
        let group = batch.group;
        let channel = &mut self.modes.channels[group as usize];
        let current = channel.revision == batch.revision;
        channel.failed = result.is_err();
        channel.acknowledged_empty =
            result.is_ok() && batch.instructions.is_empty() && batch.filters.is_empty();
        if result.is_ok() {
            match group {
                Group::Instructions => self.modes.applied_instructions = batch.instructions,
                Group::Exceptions => self.modes.applied_filters = batch.filters,
            }
        }
        if !current {
            // Never publish IDs, verification, or errors for a superseded set.
            self.transmit_group(group);
        } else if let Ok(body) = result {
            self.verify_modes(group, body);
        } else if let Err(error) = result {
            self.mode_failure(group, error);
        }
        self.configuration_done();
    }

    fn verify_modes(&mut self, group: Group, body: &Value) {
        let ids = &mut self.modes.channels[group as usize].ids;
        let mut response = items(body, "breakpoints").iter();
        let mut ack = |token, implicit| {
            let bp = response.next().unwrap_or(&Value::Null);
            if let Some(id) = bp["id"].as_i64() {
                ids.insert(id, token);
            }
            status(bp, false, implicit)
        };
        let summary = match group {
            Group::Instructions => {
                let rows = &mut self.state.instruction_breakpoints;
                for row in rows.iter_mut().filter(|r| {
                    !self.state.breakpoints_muted && usable_instruction(r, self.point_support)
                }) {
                    (row.verified, row.message) = ack(row.token, false);
                }
                let n = rows.iter().filter(|r| r.verified).count();
                format!(
                    "Instruction breakpoints · {n}/{} verified",
                    self.modes.applied_instructions.len()
                )
            }
            Group::Exceptions => {
                // The DAP setExceptionBreakpoints response body is optional.
                let implicit = body["breakpoints"].is_null();
                let rows = &mut self.state.exception_filters;
                for row in rows
                    .iter_mut()
                    .filter(|r| !self.state.breakpoints_muted && usable_filter(r))
                {
                    (row.verified, row.message) = ack(row.token, implicit);
                }
                let n = rows.iter().filter(|r| r.verified).count();
                let enabled = self.modes.applied_filters.len();
                format!("Exception filters · {n}/{enabled} verified")
            }
        };
        if self.configuration_sent || self.state.phase == Phase::Starting {
            self.state.info = summary;
        }
    }

    fn mode_failure(&mut self, group: Group, error: &str) {
        // A failed replacement can leave the old breakpoints live. Keep a
        // way to edit or remove them and never show a rejected edit as active.
        let message: String = error.chars().take(1024).collect();
        match group {
            Group::Instructions => {
                let rows = &mut self.state.instruction_breakpoints;
                if rows.len() + self.modes.applied_instructions.len() > MAX_ROWS {
                    rows.retain(|row| {
                        self.modes
                            .applied_instructions
                            .iter()
                            .any(|r| r.address == row.address)
                    });
                }
                for old in &self.modes.applied_instructions {
                    if let Some(row) = rows.iter_mut().find(|r| r.address == old.address) {
                        row.condition.clone_from(&old.condition);
                        row.hit_condition.clone_from(&old.hit_condition);
                    } else {
                        rows.push(old.clone());
                    }
                }
                for row in rows {
                    row.verified = false;
                    row.message.clone_from(&message);
                }
            }
            Group::Exceptions => {
                for row in &mut self.state.exception_filters {
                    let old = self
                        .modes
                        .applied_filters
                        .iter()
                        .find(|r| r.token == row.token);
                    if let Some(old) = old
                        && !self.state.breakpoints_muted
                    {
                        row.enabled = true;
                        row.condition.clone_from(&old.condition);
                    }
                    row.verified = false;
                    row.message.clone_from(&message);
                }
            }
        }
        self.output(&message);
        self.state.info = message;
    }

    pub(super) fn mode_event(&mut self, body: &Value) -> bool {
        let bp = &body["breakpoint"];
        let removed = body["reason"] == "removed";
        let Some(id) = bp["id"].as_i64() else {
            return false;
        };
        for group in [Group::Instructions, Group::Exceptions] {
            let ids = &mut self.modes.channels[group as usize].ids;
            let Some(&token) = ids.get(&id) else {
                continue;
            };
            if removed {
                ids.remove(&id);
            }
            match group {
                Group::Instructions => {
                    if let Some(row) = self
                        .state
                        .instruction_breakpoints
                        .iter_mut()
                        .find(|r| r.token == token)
                    {
                        (row.verified, row.message) = status(bp, removed, false);
                    }
                }
                Group::Exceptions => {
                    if let Some(row) = self
                        .state
                        .exception_filters
                        .iter_mut()
                        .find(|r| r.token == token)
                    {
                        (row.verified, row.message) = status(bp, removed, false);
                    }
                }
            }
            return true;
        }
        false
    }

    pub(super) fn instruction_hit(&self, body: &Value) -> Option<String> {
        let ids = &self.modes.channels[Group::Instructions as usize].ids;
        let token = items(body, "hitBreakpointIds")
            .iter()
            .find_map(|v| ids.get(&v.as_i64()?))?;
        let row = self
            .state
            .instruction_breakpoints
            .iter()
            .find(|r| r.token == *token)?;
        Some(format!("Paused · Instruction breakpoint · {}", row.address))
    }
}
